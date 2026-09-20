#!/usr/bin/env node
// build.js — FormaOS 一键构建/运行脚本
//
// 用法：
//   node build.js            等同 build（编译全部并打包 disk.img）
//   node build.js build      LibOS/Userspace/Kernel 编译 + 打包 disk.img
//   node build.js run        build 后启动 QEMU（SDL 窗口）
//   node build.js test       build 后无头跑 boot/run_tests.js 全套件回归
//   node build.js test hello boot   只跑指定用例
//   node build.js test-no-uutils stdhello  跳过 uutils 构建后跑指定用例
//   node build.js build-no-uutils  跳过 uutils 构建并打包 disk.img
//   node build.js clean      删除全部可重建产物、磁盘镜像与测试临时文件
//
// 环境：本机 bash 是极简 MSYS2（无 make/ls/rm），故用 Node 统一编排。
// 工具链由 rust-toolchain.toml 指定（stable），内核目标 x86_64-unknown-none.json，
// 用户态目标由 image_config.json 的 forma_std target 声明。

'use strict';
const cp   = require('child_process');
const fs   = require('fs');
const path = require('path');
const { prepareToolchain } = require(path.join(__dirname, '..', 'forma-rust-std', 'prepare_std_toolchain.js'));

// 用户态 std 程序统一使用 nightly 工具链：其 rust-src 的 std/Cargo.toml 依赖
// 锁定本地 fork libc 0.2.189（cargo build-std 不应用 [patch]，本地 libc 只能
// 经 std 依赖声明注入）。配置集中见 .cargo/config.toml；此处仅注入工具链路径。
const NIGHTLY_TOOLCHAIN = process.env.FORMA_NIGHTLY_TOOLCHAIN ||
    'nightly-x86_64-pc-windows-gnu';
const NIGHTLY_RUSTUP_BIN = path.join(
    process.env.USERPROFILE || '', '.rustup', 'toolchains', NIGHTLY_TOOLCHAIN, 'bin',
);
process.env.FORMA_CARGO ||= process.env.FORMA_CARGO ||
    path.join(NIGHTLY_RUSTUP_BIN, 'cargo.exe');
process.env.FORMA_RUSTC ||= process.env.FORMA_RUSTC ||
    path.join(NIGHTLY_RUSTUP_BIN, 'rustc.exe');

// RUSTC_BOOTSTRAP=1 允许 stable 工具链使用 -Zbuild-std / -Zjson-target-spec
// （自定义 JSON target 需要这些 unstable flag；build-std 编译标准库）
const RUSTC_BOOTSTRAP = '1';
const ROOT      = __dirname;

// redoxfs 已解耦为仓库内 redoxfs-0.9.1-fixed 源码；其官方 redoxfs-ar
// （用法 `redoxfs-ar DISK FOLDER`）供 mk_redoxfs_disk.js 打包根分区。
process.env.REDOXFS_AR ||= path.join(
    ROOT, 'redoxfs-0.9.1-fixed', 'target', 'x86_64-pc-windows-gnu', 'release', 'redoxfs-ar.exe',
);
const KERNEL_TGT = 'x86_64-unknown-none.json';
const KERNEL_BIN = path.join(ROOT, 'target', 'x86_64-unknown-none', 'release', 'forma-os');
const USER_DIR   = path.join(ROOT, 'userspace');
function readJson(file) {
    try {
        return JSON.parse(fs.readFileSync(file, 'utf8'));
    } catch (error) {
        throw new Error(`${path.relative(ROOT, file)}: invalid JSON: ${error.message}`);
    }
}
const IMAGE_CONFIG = readJson(path.join(ROOT, 'boot', 'image_config.json'));
const TEST_MANIFEST = readJson(path.join(ROOT, 'boot', 'test_manifest.json'));
// Keep build-std artifacts separate from the legacy target cache. Cargo does
// not always invalidate a patched libc inside the build-std dependency graph.
const DYNAMIC_BUILD = IMAGE_CONFIG.build.targets.dynamic;
const UUTILS_DIR = path.join(ROOT, 'third_party', 'uutils-coreutils');
const UUTILS_BUILD = IMAGE_CONFIG.build.targets.uutils;
const UUTILS_TARGET_DIR = path.join(ROOT, UUTILS_BUILD.cargo_target_dir);
const UUTILS_BIN_DIR = path.join(ROOT, UUTILS_BUILD.artifact_dir);
const DYNAMIC_TGT = path.join(ROOT, DYNAMIC_BUILD.target_spec);
const DISK       = path.join(ROOT, 'disk.img');
const UEFI_DIR   = path.join(ROOT, 'boot', 'forma-boot');
const ESP_DIR    = path.join(UEFI_DIR, 'esp');
const OVMF       = path.join(UEFI_DIR, 'ovmf', 'OVMF.fd');
const ESP_QEMU   = ESP_DIR.replace(/\\/g, '/');
const QEMU       = process.env.QEMU || 'qemu-system-x86_64';
// The project uses the GNU host toolchain on Windows. `stable` otherwise
// follows rustup's default host, which is commonly MSVC and clashes with the
// MinGW linker used by this build. Set FORMA_RUSTUP_TOOLCHAIN to override it.
const RUSTUP_TOOLCHAIN = process.env.FORMA_RUSTUP_TOOLCHAIN || (
    process.platform === 'win32' ? 'stable-x86_64-pc-windows-gnu' : 'stable'
);
if (process.platform === 'win32' && /windows-msvc$/i.test(RUSTUP_TOOLCHAIN)) {
    throw new Error(
        `MSVC toolchain is unsupported by this build; use ${'stable-x86_64-pc-windows-gnu'} ` +
        `or set FORMA_RUSTUP_TOOLCHAIN to another *-windows-gnu toolchain`,
    );
}
const LEGACY_BUILD_STD_ARGS = [
    '--target', DYNAMIC_TGT,
    '-Zbuild-std=core,alloc,compiler_builtins',
    '-Zbuild-std-features=compiler-builtins-mem',
    '-Zjson-target-spec',
];

function windowsCompilerPath(env) {
    if (env.MINGW_BIN) return env.MINGW_BIN;
    const result = cp.spawnSync('where.exe', ['gcc.exe'], { encoding: 'utf8', env });
    if (result.status !== 0) return null;
    const compiler = result.stdout.split(/\r?\n/).map(line => line.trim()).find(Boolean);
    return compiler ? path.dirname(compiler) : null;
}

function prependWindowsPath(env, directory) {
    const key = Object.keys(env).find(name => name.toLowerCase() === 'path') || 'Path';
    env[key] = `${directory}${path.delimiter}${env[key] || ''}`;
}

function entryName(entry) { return typeof entry === 'string' ? entry : entry.name; }
function findUutilsBinary() {
    for (const name of ['coreutils', 'coreutils.exe']) {
        const candidate = path.join(UUTILS_BIN_DIR, name);
        if (fs.existsSync(candidate)) return candidate;
    }
    return null;
}
function declaredEntries(section) {
    return (IMAGE_CONFIG[section]?.list || []).map(entry => ({
        name: entryName(entry),
        buildTarget: typeof entry === 'object' && entry.build_target
            ? entry.build_target
            : IMAGE_CONFIG[section]?.build_target || 'legacy',
        sourcePath: typeof entry === 'object' ? entry.source_path : null,
    }));
}
const PACKAGED_PROGRAMS = ['programs', 'tools'].flatMap(declaredEntries);
const FORMA_STD_PACKAGES = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'forma_std')
    .map(entry => entry.name);
const UUTILS_COMMANDS = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'uutils')
    .map(entry => entry.name);
const DYNAMIC_PACKAGES = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'dynamic')
    .map(entry => entry.name);
// 全部 std 程序（动态链接形态统一构建）；独立目录的动态加载器测试程序
// （dynprog/dynerror/dynlargeimage/dynlargesymbols）由 buildDynamicTests 单独构建，非 workspace 成员。
const ALL_STD_PACKAGES = [...new Set(
    [...FORMA_STD_PACKAGES, ...DYNAMIC_PACKAGES].filter(name =>
        !['dynprog', 'dynerror', 'dynlargeimage', 'dynlargesymbols'].includes(name)),
)];
let FORMA_STD_TOOLCHAIN;

class BuildError extends Error {}

function requireFile(file, label) {
    if (!file || !fs.existsSync(file) || !fs.statSync(file).isFile()) {
        throw new BuildError(`missing ${label}: ${file || '(no path)'}`);
    }
    return file;
}

function removeFile(file) {
    try { fs.rmSync(file, { force: true }); } catch (error) {
        throw new BuildError(`cannot remove ${file}: ${error.message}`);
    }
}

function sh(cmd, args, opts) {
    let env;
    if (cmd === 'cargo') {
        // RUSTC_BOOTSTRAP=1 让 stable 工具链接受 -Zbuild-std / -Zjson-target-spec。
        // 无论调用方是否提供 env，都注入该变量。
        env = { ...(opts && opts.env ? opts.env : process.env), RUSTC_BOOTSTRAP };
        opts = { ...opts, env };
        if (process.platform === 'win32') {
            const compilerDir = windowsCompilerPath(env);
            if (compilerDir) prependWindowsPath(env, compilerDir);
            args = ['run', RUSTUP_TOOLCHAIN, 'cargo', ...args];
            cmd = 'rustup';
        }
    }
    const r = cp.spawnSync(cmd, args, { stdio: 'inherit', ...opts });
    if (r.status !== 0) {
        console.error(`\n[build.js] 命令失败 (exit ${r.status}): ${cmd} ${args.join(' ')}`);
        if (r.error) console.error(`[build.js] spawn error: ${r.error.code || r.error.name}: ${r.error.message}`);
        if (r.signal) console.error(`[build.js] terminated by signal: ${r.signal}`);
        throw new BuildError(`command failed (${r.status ?? 'unknown'}): ${cmd} ${args.join(' ')}`);
    }
    return r;
}

function buildKernel() {
    console.log('==> [1/3] 编译内核 (release, x86_64-unknown-none)...');
    sh('cargo', ['build', '--release', '--target', KERNEL_TGT, '--features', 'redoxfs',
        '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec'], { cwd: ROOT });
}

function buildBootloader() {
    console.log('==> Build UEFI bootloader (release, x86_64-unknown-uefi)...');
    sh('cargo', [
        'build', '--release', '--target', 'x86_64-unknown-uefi',
        // Rebuild core/compiler_builtins for the UEFI target so Rust's f16
        // formatting paths resolve their half-float intrinsics under rust-lld.
        '-Zbuild-std=core,alloc,compiler_builtins',
        '-Zbuild-std-features=compiler-builtins-mem',
    ], { cwd: UEFI_DIR, env: { ...process.env, RUSTUP_TOOLCHAIN: '1.97.0-x86_64-unknown-linux-gnu' } });
    const efi = path.join(UEFI_DIR, 'target', 'x86_64-unknown-uefi', 'release', 'forma-boot.efi');
    requireFile(efi, 'UEFI bootloader');
    for (const destination of [
        path.join(ESP_DIR, 'EFI', 'BOOT', 'BOOTX64.EFI'),
        path.join(ESP_DIR, 'EFI', 'FormaOS', 'BOOTX64.EFI'),
    ]) {
        fs.mkdirSync(path.dirname(destination), { recursive: true });
        fs.copyFileSync(efi, destination);
    }
    const kernelDestination = path.join(ESP_DIR, 'EFI', 'FormaOS', 'kernel.elf');
    fs.mkdirSync(path.dirname(kernelDestination), { recursive: true });
    fs.copyFileSync(KERNEL_BIN, kernelDestination);
}

function doCheck() {
    console.log('==> Check PIE kernel...');
    sh('cargo', ['check', '--release', '--target', KERNEL_TGT, '--features', 'redoxfs',
        '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec'], { cwd: ROOT });
    console.log('==> Check UEFI bootloader...');
    sh('cargo', [
        'check', '--release', '--target', 'x86_64-unknown-uefi',
        '-Zbuild-std=core,alloc,compiler_builtins',
        '-Zbuild-std-features=compiler-builtins-mem',
    ], { cwd: UEFI_DIR });
}

function buildUserspace({ skipUutils = false } = {}) {
    // LibOS 是 userspace workspace 成员，随 workspace 一起编译（含 rt/alloc）。
    console.log('==> [2/3] 编译 LibOS + Userspace (release, Forma std)...');
    // Serialize no_std user binary links; Windows GNU lld can crash when
    // several workspace linkers run concurrently.
    const legacyExcludes = [
        ...FORMA_STD_PACKAGES,
        ...UUTILS_COMMANDS,
        ...DYNAMIC_PACKAGES,
        'forma-std-app',
        // workspace 内的 std 测试程序（非打包产物）
        'futextest', 'ipctest',
    ];
    sh('cargo', [
        'build', '--release', '--workspace',
        ...legacyExcludes.flatMap(name => ['--exclude', name]),
        ...LEGACY_BUILD_STD_ARGS,
    ], {
        cwd: USER_DIR,
        // dalek 4.1.3 等老依赖与新版 stable 不兼容；userspace 统一用 1.97.0。
        env: {
            ...process.env,
            RUSTUP_TOOLCHAIN: '1.97.0-x86_64-unknown-linux-gnu',
            // dalek 4.1.3 在自定义 target 上 simd 后端不可用，强制 serial 后端。
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd'
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd',
            CARGO_BUILD_JOBS: '1',
        },
    });
    // 动态组件（libsystem/dynlinker/探针）先构建，std 程序链接依赖 libsystem。
    buildDynamicTests();
    buildFormaStdPackages(ALL_STD_PACKAGES);
    if (!skipUutils) buildUutils();
}

function buildUutils() {
    if (UUTILS_COMMANDS.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> Build uutils coreutils: ${UUTILS_COMMANDS.join(', ')}...`);
    const args = [
        'build', '--release', '--target', DYNAMIC_TGT, '--no-default-features',
        '--manifest-path', path.join(UUTILS_DIR, 'Cargo.toml'),
        // uutils requests fat LTO, which cannot consume Forma's custom-std
        // bitcode reliably. Keep this override local to the Forma build.
        '--config', 'profile.release.lto=false',
                '--features', UUTILS_COMMANDS.join(','),
        '-Zbuild-std=core,compiler_builtins,std,panic_abort',
        // std 内嵌 backtrace 的 gimli 符号化路径需要 object/addr2line；开 backtrace feature 一并构建（纯构建配置）
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
    ];
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    sh(FORMA_STD_TOOLCHAIN.cargo, args, {
        cwd: UUTILS_DIR,
        env: {
            ...process.env,
            RUSTC_BOOTSTRAP,
            RUSTC: FORMA_STD_TOOLCHAIN.rustc,
            STD_ENV_ARCH: 'x86_64',
            FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libsystem', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
            FORMA_LIBC_DIR: path.join(ROOT, 'userspace', 'libc', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
            // Forma std is built for an unknown platform: every std-using crate
            // needs the restricted_std feature gate. Third-party crates can't
            // declare it, so enable it globally for this target build.
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" -C link-arg=-pie -Z force-unstable-if-unmarked'
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" -C link-arg=-pie -Z force-unstable-if-unmarked',
            CARGO_BUILD_JOBS: '1',
            CARGO_TARGET_DIR: UUTILS_TARGET_DIR,
        },
    });
}

function buildFormaStdPackages(packages) {
    const selected = [...new Set(packages)].filter(Boolean);
    if (selected.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> Build Forma std packages (dynamic): ${selected.join(', ')}...`);
    const args = [
        'build', '--release', '--target', DYNAMIC_TGT,
        '-Zbuild-std=core,compiler_builtins,std,panic_abort',
        // std 内嵌 backtrace 的 gimli 符号化路径需要 object/addr2line；开 backtrace feature 一并构建（纯构建配置）
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
            ];
    for (const name of selected) args.push('-p', name);
    sh(FORMA_STD_TOOLCHAIN.cargo, args, {
        cwd: USER_DIR,
        env: {
            ...process.env,
            RUSTC_BOOTSTRAP,
            RUSTC: FORMA_STD_TOOLCHAIN.rustc,
            // std/build.rs 在本构建下不执行：STD_ENV_ARCH 需手动补
            STD_ENV_ARCH: 'x86_64',
            FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libsystem', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
            FORMA_LIBC_DIR: path.join(ROOT, 'userspace', 'libc', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
            // build-std 的 std 内嵌 backtrace：backtrace_in_libstd 必须显式传入，
            // 否则 gimli 符号化路径被打开且引不到 object/addr2line（std build.rs 在此构建下不执行）。
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd -C link-arg=-pie -Z force-unstable-if-unmarked'
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd -C link-arg=-pie -Z force-unstable-if-unmarked',
            CARGO_BUILD_JOBS: '1',
            CARGO_TARGET_DIR: path.join(ROOT, DYNAMIC_BUILD.artifact_dir, '..', '..'),
        },
    });
}

// Build only selected workspace packages; shared libos dependencies remain
// available while unrelated user programs are skipped.
function buildUserspacePackages(packages, { skipUutils = false } = {}) {
    const selected = [...new Set(packages)].filter(Boolean);
    if (selected.length === 0) return;
    const legacy = selected.filter(name =>
        !FORMA_STD_PACKAGES.includes(name)
        && !UUTILS_COMMANDS.includes(name)
        && !DYNAMIC_PACKAGES.includes(name)
    );
    if (legacy.length > 0) {
        console.log(`==> [2/3] Build selected userspace packages: ${legacy.join(', ')}...`);
    }
    const args = ['build', '--release', ...LEGACY_BUILD_STD_ARGS];
    for (const name of legacy) args.push('-p', name);
    if (legacy.length > 0) {
        sh('cargo', args, {
            cwd: USER_DIR,
            env: {
                ...process.env,
                RUSTUP_TOOLCHAIN: '1.97.0-x86_64-unknown-linux-gnu',
                RUSTFLAGS: process.env.RUSTFLAGS
                    ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd'
                    : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd',
                CARGO_BUILD_JOBS: '1',
            },
        });
    }
    // 动态组件先构建（std 程序链接依赖 libsystem），再构建选中的 std 程序。
    buildDynamicTests();
    buildFormaStdPackages(selected.filter(name => ALL_STD_PACKAGES.includes(name)));
    if (!skipUutils && selected.some(name => UUTILS_COMMANDS.includes(name))) buildUutils();
}

function buildDynamicTests() {
    console.log('==> 构建动态链接回归组件...');
    for (const project of IMAGE_CONFIG.build?.dynamic_projects || []) {
        // The loader and probe libraries are no_std. Dynamic std smoke tests
        // explicitly opt into the Forma-patched Rust std below.
        const args = [
            'build', '--release', '--target', DYNAMIC_TGT,
            project.build_std
                ? '-Zbuild-std=core,compiler_builtins,std,panic_abort'
                : '-Zbuild-std=core,alloc,compiler_builtins',
            '-Zbuild-std-features=compiler-builtins-mem',
            '-Zjson-target-spec',
        ];
        if (project.manifest) args.push('--manifest-path', path.join(ROOT, project.manifest));
        if (project.package) args.push('-p', project.package);
        if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
        // Some dynamic projects invoke the prepared stable Cargo directly,
        // bypassing `sh('cargo', ...)`; keep the build-std gate explicit.
        const env = { ...process.env, RUSTC_BOOTSTRAP, STD_ENV_ARCH: 'x86_64' };
        for (const [key, value] of Object.entries(project.env || {})) {
            if (key === 'RUSTFLAGS_APPEND') env.RUSTFLAGS = `${env.RUSTFLAGS || ''} ${value}`.trim();
            else env[key] = path.isAbsolute(value) ? value : path.join(ROOT, value);
        }
        if (project.build_std) {
            FORMA_STD_TOOLCHAIN ||= prepareToolchain();
            env.RUSTC = FORMA_STD_TOOLCHAIN.rustc;
            env.CARGO_TARGET_DIR = path.join(ROOT, DYNAMIC_BUILD.artifact_dir, '..', '..');
                        sh(FORMA_STD_TOOLCHAIN.cargo, args, { cwd: path.join(ROOT, project.cwd), env });
        } else {
            sh('cargo', args, { cwd: path.join(ROOT, project.cwd), env });
        }
        if (project.post_build?.weaken_symbol) {
            weakenElfDynamicSymbol(
                path.join(ROOT, project.post_build.artifact),
                project.post_build.weaken_symbol,
            );
        }
    }
}

// Rust stable does not expose ELF weak definitions as a source-level feature.
// Patch only the generated ELF dynsym binding after linking; the input is
// validated as ELF64 little-endian and no source or third-party artifact is
// modified.
function weakenElfDynamicSymbol(file, symbolName) {
    // 沙箱病灶恢复：release 根被 rename 写坏（data）时，从同目录 deps/*.tmp* 找回真 ELF
    try {
        const probe = fs.readFileSync(file);
        const bad = probe.length < 64 || probe.readUInt32LE(0) !== 0x464c457f;
        if (bad) {
            const deps = path.join(path.dirname(file), 'deps');
            if (fs.existsSync(deps)) {
                const base = path.basename(file);
                const cands = fs.readdirSync(deps).filter(n => n.startsWith(base + '.')).sort().reverse();
                for (const c of cands) {
                    const p2 = path.join(deps, c);
                    const d = fs.readFileSync(p2);
                    if (d.length >= 64 && d.readUInt32LE(0) === 0x464c457f) {
                        fs.writeFileSync(file, d);
                        console.log(`[restore] ${base} <- ${c} (${d.length}B)`);
                        break;
                    }
                }
            }
        }
    } catch (e) { /* 文件不存在等，由下方校验报错 */ }
    const data = fs.readFileSync(file);
    if (data.length < 64 || data.readUInt32LE(0) !== 0x464c457f || data[4] !== 2 || data[5] !== 1) {
        throw new BuildError(`post-build artifact is not ELF64 little-endian: ${file}`);
    }
    const sectionOffset = Number(data.readBigUInt64LE(40));
    const sectionSize = data.readUInt16LE(58);
    const sectionCount = data.readUInt16LE(60);
    if (!sectionOffset || !sectionSize || !sectionCount || sectionOffset + sectionSize * sectionCount > data.length) {
        throw new BuildError(`invalid ELF section table: ${file}`);
    }
    for (let index = 0; index < sectionCount; index++) {
        const section = sectionOffset + index * sectionSize;
        if (data.readUInt32LE(section + 4) !== 11) continue; // SHT_DYNSYM
        const symbolsOffset = Number(data.readBigUInt64LE(section + 24));
        const symbolsSize = Number(data.readBigUInt64LE(section + 32));
        const entrySize = Number(data.readBigUInt64LE(section + 56));
        const stringSection = data.readUInt32LE(section + 40);
        const strings = sectionOffset + stringSection * sectionSize;
        const stringsOffset = Number(data.readBigUInt64LE(strings + 24));
        const stringsSize = Number(data.readBigUInt64LE(strings + 32));
        if (entrySize !== 24 || symbolsOffset + symbolsSize > data.length ||
            stringsOffset + stringsSize > data.length) {
            throw new BuildError(`invalid ELF dynamic symbol table: ${file}`);
        }
        for (let offset = symbolsOffset; offset < symbolsOffset + symbolsSize; offset += entrySize) {
            const nameOffset = data.readUInt32LE(offset);
            if (nameOffset >= stringsSize) continue;
            const end = data.indexOf(0, stringsOffset + nameOffset);
            if (end < 0 || end >= stringsOffset + stringsSize) continue;
            if (data.subarray(stringsOffset + nameOffset, end).toString('ascii') !== symbolName) continue;
            data[offset + 4] = (data[offset + 4] & 0x0f) | 0x20; // STB_WEAK << 4
            fs.writeFileSync(file, data);
            return;
        }
    }
    throw new BuildError(`dynamic symbol not found: ${symbolName} in ${file}`);
}

function packDiskLegacy() {
    console.log('==> [3/3] 打包 disk.img...');
    const args = ['boot/mk_redoxfs_disk.js'];
    for (const entry of PACKAGED_PROGRAMS) {
        const artifactDir = IMAGE_CONFIG.build?.targets?.[entry.buildTarget]?.artifact_dir;
        const output = artifactDir ? path.join(ROOT, artifactDir) : null;
        if (!output) throw new Error(`No artifact directory for build target ${entry.buildTarget}`);
        const bin = entry.buildTarget === 'uutils'
            ? findUutilsBinary()
            : (entry.sourcePath ? path.resolve(ROOT, entry.sourcePath) : path.join(output, entry.name));
        if (bin && fs.existsSync(bin)) { args.push('--' + entry.name, path.relative(ROOT, bin)); }
        else { console.warn(`   (跳过缺失的用户程序: ${entry.name})`); }
    }
    args.push('-o', 'disk.img');
    sh('node', args, { cwd: ROOT });
}

function packDisk({ skipUutils = false } = {}) {
    requireFile(KERNEL_BIN, 'kernel');
    const staging = `${DISK}.tmp-${process.pid}`;
    removeFile(staging);
    const args = ['boot/mk_redoxfs_disk.js'];
    const missing = [];
    for (const entry of PACKAGED_PROGRAMS) {
        const artifactDir = IMAGE_CONFIG.build?.targets?.[entry.buildTarget]?.artifact_dir;
        const output = artifactDir ? path.join(ROOT, artifactDir) : null;
        if (!output) throw new BuildError(`no artifact directory for ${entry.buildTarget}`);
        const bin = entry.buildTarget === 'uutils'
            ? findUutilsBinary()
            : (entry.sourcePath ? path.resolve(ROOT, entry.sourcePath) : path.join(output, entry.name));
        if (bin && fs.existsSync(bin)) args.push('--' + entry.name, path.relative(ROOT, bin));
        else if (!(skipUutils && entry.buildTarget === 'uutils')) missing.push(`${entry.name} (${entry.buildTarget})`);
    }
    for (const entry of IMAGE_CONFIG.libraries?.list || []) {
        const file = entry.source_path ? path.resolve(ROOT, entry.source_path) : null;
        if (!file || !fs.existsSync(file)) missing.push(`${entryName(entry)} (library)`);
    }
    if (missing.length) throw new BuildError(`required image artifacts are missing:\n  ${missing.join('\n  ')}`);
    args.push('-o', path.relative(ROOT, staging));
    try {
        sh('node', args, { cwd: ROOT });
        requireFile(staging, 'staged disk image');
        try {
            fs.renameSync(staging, DISK);
        } catch (renameError) {
            // Windows/NTFS 偶尔拒绝原地改名（句柄未释放或扫描锁），
            // 回退为逐块复制，保证构建收尾不被瞬时锁破坏。
            fs.copyFileSync(staging, DISK);
            removeFile(staging);
        }
    } catch (error) {
        removeFile(staging);
        throw error;
    }
}

function doDynamicBuild(userPackages = null, { skipUutils = false } = {}) {
    buildKernel();
    buildBootloader();
    if (userPackages) buildUserspacePackages(userPackages, { skipUutils });
    else buildUserspace({ skipUutils });
    packDisk({ skipUutils });
}

function doFocusedBuild(filters, { skipUutils = false } = {}) {
    // packDisk() creates one coherent system image rather than a per-test
    // subset. A clean tree therefore needs every non-uutils image program,
    // even when the caller selected only one regression. Keep the selected
    // packages too so test manifests remain the source of test dependencies.
    const packages = [
        ...(TEST_MANIFEST.common_packages || []),
        ...PACKAGED_PROGRAMS
            .filter(entry => entry.buildTarget !== 'uutils')
            .map(entry => entry.name),
    ];
    let hasDynamic = false;
    for (const name of filters) {
        if (!(name in TEST_MANIFEST.packages)) return false;
        if ((TEST_MANIFEST.dynamic_tests || []).includes(name)) hasDynamic = true;
        packages.push(...TEST_MANIFEST.packages[name]);
    }
    // Dynamic regressions exercise the loader and need no coreutils. Keeping
    // uutils out of this path also prevents unrelated host-libc link failures
    // from masking a dynamic-loader result.
    if (hasDynamic) doDynamicBuild(packages, { skipUutils: true });
    else {
        buildKernel();
        buildBootloader();
        buildUserspacePackages(packages, { skipUutils });
        packDisk({ skipUutils });
    }
    return true;
}

function filterTestsForUutils(filters) {
    const requested = filters.length === 0
        ? Object.keys(TEST_MANIFEST.packages)
        : filters;
    const runnable = [];
    for (const name of requested) {
        const packages = TEST_MANIFEST.packages[name];
        if (!packages) {
            runnable.push(name);
            continue;
        }
        const missing = packages.filter(pkg => UUTILS_COMMANDS.includes(pkg));
        if (missing.length !== 0) {
            console.log(`[SKIP] ${name}: requires uutils command(s): ${missing.join(', ')}`);
            continue;
        }
        runnable.push(name);
    }
    return runnable;
}

function doTestFast({ skipUutils = false } = {}) {
    const requested = process.argv.slice(3)
        .map(n => TEST_MANIFEST.aliases?.[n] || n);
    const filters = skipUutils ? filterTestsForUutils(requested) : requested;
    if (filters.length === 0) doDynamicBuild(null, { skipUutils });
    else if (!doFocusedBuild(filters, { skipUutils })) {
        console.warn('   Unknown test filter; falling back to a full build');
        doDynamicBuild(null, { skipUutils });
    }
    console.log('\n==> Running boot regression tests...');
    sh('node', ['boot/run_tests.js', ...filters], { cwd: ROOT });
}

function doBuild() {
    // Dynamic linking is part of the base system image. Keep manual runs
    // aligned with test images so runtime-loaded libraries are always packed.
    doDynamicBuild();
    console.log('\n==> 构建完成: ' + DISK);
}

function doBuildNoUutils() {
    doDynamicBuild(null, { skipUutils: true });
    console.log('\n==> 构建完成（已跳过 uutils）: ' + DISK);
}

function doRun() {
    doBuild();
    console.log('\n==> 启动 QEMU (GTK, keyboard grab on hover)...');
    sh(QEMU, [
        '-machine', 'q35',
        '-drive', `if=pflash,format=raw,readonly=on,file=${OVMF}`,
        '-device', 'ich9-ahci,id=ahci',
        '-drive', `id=root,file=${DISK},format=raw,if=none`,
        '-device', 'ide-hd,drive=root,bus=ahci.0',
        '-drive', `id=esp,file=fat:ro:${ESP_QEMU},format=raw,if=none`,
        '-device', 'qemu-xhci,id=xhci',
        '-device', 'usb-storage,drive=esp,bus=xhci.0',
        '-m', '256M',
        '-display', 'gtk,grab-on-hover=on',
        '-k', 'en-us',
    ],
       { cwd: ROOT });
}

function rmrf(p) {
    if (!fs.existsSync(p)) return;
    fs.rmSync(p, { recursive: true, force: true });
    console.log('   删除 ' + (path.relative(ROOT, p) || '.'));
}

function removeFileIfPresent(file) {
    if (!fs.existsSync(file)) return;
    fs.rmSync(file, { force: true });
    console.log('   删除 ' + path.relative(ROOT, file));
}

function removeTargetDirectories(root) {
    if (!fs.existsSync(root)) return;
    for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
        if (entry.name === '.git' || entry.name === 'node_modules') continue;
        const full = path.join(root, entry.name);
        if (entry.isDirectory() && entry.name === 'target') {
            rmrf(full);
            continue;
        }
        if (entry.isDirectory()) removeTargetDirectories(full);
    }
}

function doClean() {
    console.log('==> 清理全部可重建产物与测试临时文件...');

    // Cargo may create independent target directories for the kernel,
    // bootloader, userspace crates, uutils and the bundled filesystem tool.
    // Discover them instead of maintaining a list that will silently age.
    removeTargetDirectories(ROOT);
    for (const prefix of [
        path.join(USER_DIR, 'target-std-fresh'),
        path.join(ROOT, 'boot', 'redoxfs-win', 'target-std-fresh'),
    ]) {
        if (!fs.existsSync(path.dirname(prefix))) continue;
        for (const name of fs.readdirSync(path.dirname(prefix))) {
            if (name.startsWith(path.basename(prefix))) rmrf(path.join(path.dirname(prefix), name));
        }
    }

    // These are build/test outputs. Source assets such as font_8x16.bin and
    // checked-in boot scripts are intentionally outside this list.
    for (const file of [
        DISK,
        path.join(ROOT, 'hdd.img'),
        path.join(ROOT, 'nr.bin'),
        path.join(UEFI_DIR, 'qemu.log'),
    ]) removeFileIfPresent(file);
    rmrf(path.join(UEFI_DIR, 'esp'));

    const bootDir = path.join(ROOT, 'boot');
    if (fs.existsSync(bootDir)) {
        for (const name of fs.readdirSync(bootDir)) {
            if (name.startsWith('.redoxfs-image-')) rmrf(path.join(bootDir, name));
            if (/^_serial_.*\.log$/.test(name) || /^_iret_.*\.log$/.test(name)) {
                removeFileIfPresent(path.join(bootDir, name));
            }
            if (/^_pm_.*\.bin$/.test(name)) removeFileIfPresent(path.join(bootDir, name));
        }
    }
    console.log('==> 清理完成（源码、依赖缓存、UEFI 固件与 boot 脚本已保留）');
}

process.on('uncaughtException', error => {
    console.error(`\n[build.js] ${error.message}`);
    process.exitCode = 1;
});

const cmd = process.argv[2] || 'build';
switch (cmd) {
    case 'check': doCheck(); break;
    case 'build': doBuild(); break;
    case 'run':   doRun();   break;
    case 'test':  doTestFast();  break;
    case 'test-no-uutils': doTestFast({ skipUutils: true }); break;
    case 'build-no-uutils': doBuildNoUutils(); break;
    case 'dynamic-test': doDynamicBuild(null, { skipUutils: true }); break;
    case 'pack-no-uutils': packDisk({ skipUutils: true }); break;
    case 'clean': doClean(); break;
    default:
        console.log('用法: node build.js [check|build|build-no-uutils|run|test|test-no-uutils|dynamic-test|clean]');
        process.exit(1);
}
