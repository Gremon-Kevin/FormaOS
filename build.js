#!/usr/bin/env node
// build.js — FormaOS 构建入口：构建内核/用户态/磁盘镜像并运行测试。
//
// 用法：
//   node build.js            默认 build：构建内核+用户态+打包 disk.img
//   node build.js build      LibOS/Homepace/Kernel 全量构建 + 打包 disk.img
//   node build.js run        build 后启动 QEMU（GTK 窗口，交互测试）
//   node build.js test       build 测试镜像后跑 boot/test/run_tests.js 串口聚合测试
//   node build.js test hello boot   只跑指定测试用例（按名匹配）
//   node build.js test-no-uutils stdhello  跳过 uutils 那步（仅跑 std 测试）
//   node build.js build-no-uutils  跳过 uutils 构建，直接打包 disk.img
//   node build.js clean      递归清理所有 target/ 与产物（含 vendored 工具）
//
// 环境依赖：bash（MSYS2 即可，内置 make/ls/rm）；Node 用于脚本编排。
// 工具链由 rust-toolchain.toml 锁定（stable + RUSTC_BOOTSTRAP=1）。target：x86_64-unknown-none.json
// 镜像配置由 image_config.json 与 forma_std target 描述共同决定。

'use strict';
const cp   = require('child_process');
const fs   = require('fs');
const crypto = require('crypto');
const path = require('path');
const prepareToolchain = require('./tools/build/prepare_toolchain.js');
const { check: checkLibsystemSymbols } = require('./tools/libsystem_symbols.js');
const { check: checkArch } = require('./tools/arch_check.js');

// 构建 std：用本仓库 fork 的 libc 0.2.189 配合 build-std，nightly 不必需。
// 不 fork libc 时，build-std 会拉 crates.io 上游 libc（[patch] 未生效）。
// std 的 Cargo.toml 与 .cargo/config.toml 配置见仓库根。
//
// 工具链**不写死机器**：通道名按宿主三元组推导，bin 目录用 rustup which 查询，
// 换电脑/换用户名/换 rustup 安装位置都不需要改这个文件。
// 顺序：FORMA_RUSTUP_TOOLCHAIN 显式覆盖 > Windows 上强制 *-windows-gnu > nightly。
function detectHostTriple() {
    try {
        const out = cp.execFileSync('rustc', ['-vV'], { encoding: 'utf8' });
        const match = /host:\s*(\S+)/.exec(out);
        if (match) return match[1];
    } catch { /* rustc 不在 PATH：doctor 会给出安装指引 */ }
    const arch = process.arch === 'arm64' ? 'aarch64' : 'x86_64';
    if (process.platform === 'win32') return `${arch}-pc-windows-gnu`;
    if (process.platform === 'darwin') return `${arch}-apple-darwin`;
    return `${arch}-unknown-linux-gnu`;
}

const HOST_TRIPLE = detectHostTriple();

function selectRustupToolchain() {
    if (process.env.FORMA_RUSTUP_TOOLCHAIN) return process.env.FORMA_RUSTUP_TOOLCHAIN;
    if (process.platform === 'win32') {
        // MSVC 的 link.exe 与本仓库的 MinGW/rust-lld 链接链冲突，Windows 一律用 gnu 宿主。
        const host = /-gnu$/.test(HOST_TRIPLE) ? HOST_TRIPLE : HOST_TRIPLE.replace(/-msvc$/, '-gnu');
        return `nightly-${host}`;
    }
    return 'nightly';
}

const RUSTUP_TOOLCHAIN = selectRustupToolchain();

function rustupToolchainBin(toolchain) {
    const cargoName = process.platform === 'win32' ? 'cargo.exe' : 'cargo';
    const query = cp.spawnSync('rustup', ['which', '--toolchain', toolchain, 'cargo'], { encoding: 'utf8' });
    if (query.status === 0 && query.stdout.trim()) return path.dirname(query.stdout.trim());
    // rustup 不可用或老版本不支持 --toolchain：退回 RUSTUP_HOME 布局（提交 bug 前先保证能跑）。
    const home = process.env.RUSTUP_HOME
        || path.join(process.env.USERPROFILE || process.env.HOME || '', '.rustup');
    return path.join(home, 'toolchains', toolchain, 'bin');
}

const RUSTUP_BIN_DIR = rustupToolchainBin(RUSTUP_TOOLCHAIN);
process.env.FORMA_CARGO ||= path.join(
    RUSTUP_BIN_DIR, process.platform === 'win32' ? 'cargo.exe' : 'cargo',
);
process.env.FORMA_RUSTC ||= path.join(
    RUSTUP_BIN_DIR, process.platform === 'win32' ? 'rustc.exe' : 'rustc',
);

// RUSTC_BOOTSTRAP=1 让 stable 启用 -Zbuild-std / -Zjson-target-spec。
// JSON target 需 unstable flag；build-std 在 stable 下经 RUSTC_BOOTSTRAP 解锁。
const RUSTC_BOOTSTRAP = '1';
const ROOT      = __dirname;

// redoxfs 用 vendored 的 third_party/redoxfs；构建见 mk_redoxfs_disk.js。
// 打包靠 `redoxfs-ar DISK FOLDER`（mk_redoxfs_disk.js 封装）。
// 不预设 REDOXFS_AR：clean 会删除 vendored target/，预设路径会变成悬空
// ENOENT。mk_redoxfs_disk.js 的 vendoredArchiver() 会按需自动重建。
const KERNEL_DIR = path.join(ROOT, 'kernel');
const KERNEL_TGT = path.join(KERNEL_DIR, 'x86_64-unknown-none.json');
const KERNEL_BIN = path.join(KERNEL_DIR, 'target', 'x86_64-unknown-none', 'release', 'forma-os');
/// 内核链接脚本必须显式传给 rust-lld；不要依赖环境里可能存在的 RUSTFLAGS。
const KERNEL_LINKER = path.join(KERNEL_DIR, 'linker.ld').replace(/\\/g, '/');
const USER_DIR   = path.join(ROOT, 'userspace');
// 内核模块（.kmod）：每个驱动独立 crate，固定基址静态 ELF，构建产物
// 集中在 drivers/kernel/target/（CARGO_TARGET_DIR 由 buildKmods 统一注入，共享
// build-std 缓存——RUSTFLAGS 必须五个 crate 完全一致）。
const KMODS_DIR    = path.join(ROOT, 'drivers', 'kernel');
const KMOD_TGT_DIR = path.join(KMODS_DIR, 'target', 'x86_64-unknown-none', 'release');
function readJson(file) {
    try {
        return JSON.parse(fs.readFileSync(file, 'utf8'));
    } catch (error) {
        throw new Error(`${path.relative(ROOT, file)}: invalid JSON: ${error.message}`);
    }
}
const IMAGE_CONFIG = readJson(path.join(ROOT, 'boot', 'image', 'image_config.json'));
const TEST_MANIFEST = readJson(path.join(ROOT, 'boot', 'test', 'test_manifest.json'));
const KMOD_MANIFEST = require('./boot/image/kmod_manifest');
// 单一来源：image_config.json 的 kmods.list 决定构建哪些模块、
// 哪些是 boot-critical、以及 manifest 内容。
const KMOD_NAMES = (IMAGE_CONFIG.kmods?.list || [])
    .map(entry => String(entry.name || '').replace(/\.kmod$/, ''))
    .filter(Boolean);
const KMOD_BOOT_CRITICAL = (IMAGE_CONFIG.kmods?.list || [])
    .filter(entry => entry.boot_critical)
    .map(entry => String(entry.name || '').replace(/\.kmod$/, ''))
    .filter(Boolean);

// ---------------------------------------------------------------------------
// kmod manifest trust root
//
// 与 fpm 包使用同一把 dev Ed25519 密钥（boot/image/.formaos-package-key.pem）。
// 内核在编译期嵌入其公钥，运行时只接受签名匹配的 /System/drivers/kernel/
// kmods.manifest；镜像构建在同一步写入 kmods.manifest.sig。
// ---------------------------------------------------------------------------
const PACKAGE_KEY_FILE = path.join(ROOT, 'boot', 'image', '.formaos-package-key.pem');
const KMOD_PUBKEY_RS = path.join(ROOT, 'kernel', 'src', 'core', 'kmod_pubkey.rs');

function ensurePackageKey() {
    let privateKey;
    if (fs.existsSync(PACKAGE_KEY_FILE)) {
        privateKey = crypto.createPrivateKey(fs.readFileSync(PACKAGE_KEY_FILE));
    } else {
        privateKey = crypto.generateKeyPairSync('ed25519').privateKey;
        fs.mkdirSync(path.dirname(PACKAGE_KEY_FILE), { recursive: true });
        fs.writeFileSync(
            PACKAGE_KEY_FILE,
            privateKey.export({ format: 'pem', type: 'pkcs8' }),
        );
        console.log('build: generated fpm/kmod dev signing key (.formaos-package-key.pem)');
    }
    const der = crypto.createPublicKey(privateKey).export({ format: 'der', type: 'spki' });
    const pub = der.subarray(-32);
    const body =
        '// @generated by build.js — kmod manifest trust root.\n' +
        '// Do not edit: regenerated from boot/image/.formaos-package-key.pem.\n' +
        `pub const KMOD_PUBKEY: [u8; 32] = [${[...pub]
            .map(b => '0x' + b.toString(16).padStart(2, '0'))
            .join(', ')}];\n`;
    const old = fs.existsSync(KMOD_PUBKEY_RS) ? fs.readFileSync(KMOD_PUBKEY_RS, 'utf8') : '';
    if (old !== body) fs.writeFileSync(KMOD_PUBKEY_RS, body);
}

// ---------------------------------------------------------------------------
// Incremental image cache
// ---------------------------------------------------------------------------
// Cargo already reuses its target trees. The expensive part of repeated test
// runs is rebuilding the kernel/bootloader/kmods and repacking disk.img when
// no image input changed.  Cache the newest input mtime and only rebuild when
// a source/manifest/build script is newer than disk.img.
function newestUnder(entry, newest) {
    let st;
    try { st = fs.statSync(entry); } catch { return newest; }
    if (st.isDirectory()) {
        const base = path.basename(entry);
        if (CACHE_SKIP_DIRS.has(base) || base.startsWith('.redoxfs-image-')) return newest;
        for (const name of fs.readdirSync(entry)) {
            if (CACHE_SKIP_FILES.has(name)) continue;
            if (name.startsWith('.redoxfs-image-') || name.startsWith('_dbg_')) continue;
            newest = newestUnder(path.join(entry, name), newest);
        }
        return newest;
    }
    return Math.max(newest, st.mtimeMs);
}

// 构建开始时采样到的输入 mtime 上界（见 canReuseImage）。
let imageInputSnapshot = 0;

function imageProfile({ filters = [], includeTests = false, skipUutils = false } = {}) {
    if (!includeTests) return `full${skipUutils ? ':no-uutils' : ''}${IMAGE_VARIANT ? ':' + IMAGE_VARIANT : ''}`;
    if (filters.length === 0) return `test:all${skipUutils ? ':no-uutils' : ''}${IMAGE_VARIANT ? ':' + IMAGE_VARIANT : ''}`;
    return `test:${skipUutils ? 'no-uutils:' : ''}${[...filters].sort().join(',')}${IMAGE_VARIANT ? ':' + IMAGE_VARIANT : ''}`;
}

// 非 dynamic 的 focused 构建每次都编译**同一套**程序（全部非 uutils 程序 +
// 全部 test_programs，见 doFocusedBuild），镜像内容与选了哪个用例无关。
// 因此缓存 key 只用"静态 focused"这一档，hello/forktest/slabstress 可以
// 共用同一张 disk.img；dynamic 用例仍按 filter 区分（其包集合确实不同）。
function staticFocusedProfile(skipUutils) {
    return `test:focused${skipUutils ? ':no-uutils' : ''}${IMAGE_VARIANT ? ':' + IMAGE_VARIANT : ''}`;
}

function isDynamicTest(name) {
    return (TEST_MANIFEST.dynamic_tests || []).includes(name);
}

function newestImageInput(includeTests) {
    let newest = 0;
    const roots = [
        'kernel/src', 'kernel/Cargo.toml', 'kernel/linker.ld', 'kernel/x86_64-unknown-none.json',
        'shared', 'drivers', 'assets',
        'userspace/libs', 'userspace/services', 'userspace/tools',
        'userspace/Cargo.toml', 'userspace/Cargo.lock', 'userspace/x86_64-forma.json',
        'boot/image', 'boot/loader/src', 'packages/fpm',
        'build.js', 'tools/build',
    ];
    if (includeTests) {
        roots.push('userspace/tests', 'boot/test/test_manifest.json');
    }
    // 非 cargo 产物：libc++.so / cxxhello 由 clang 直接产出，
    // 不在 userspace/target 的常规扫描路径里，必须显式纳入新鲜度判定。
    roots.push(
        'userspace/libs/libcxx/target/x86_64-forma/release/libc++.so',
        'userspace/target/x86_64-forma/release/cxxhello',
        'userspace/target/x86_64-forma/release/cxxstltest',
        'userspace/target/x86_64-forma/release/cxxiotest',
        'userspace/target/x86_64-forma/release/cxxtest',
        // 非 cargo 产物：zsh 与 chello 在 target/zsh 下（target 默认被缓存
        // 扫描跳过），libsystem.patched.so 也是最终装盘的库。
        'target/zsh/Src/zsh',
        'target/zsh/chello',
        'target/libsystem.patched.so',
    );
    // 构建期固定文件覆盖（最小启动链的 service.conf 等）：被覆盖的文件
    // 也是镜像输入，改了必须重打镜像。
    const override = process.env.FORMA_FIXED_FILE_OVERRIDE || '';
    for (const part of override.split(';')) {
        const idx = part.indexOf('=');
        if (idx > 0) roots.push(part.slice(idx + 1).trim());
    }
    for (const rel of roots) newest = newestUnder(path.isAbsolute(rel) ? rel : path.join(ROOT, rel), newest);
    return newest;
}

function canReuseImage(profile) {
    if (FORCE_BUILD) return false;
    if (!fs.existsSync(DISK)) return false;
    let stamp;
    try { stamp = JSON.parse(fs.readFileSync(BUILD_STAMP, 'utf8')); } catch { return false; }
    if (stamp.profile !== profile) return false;
    const includeTests = profile.startsWith('test:');
    const newest = newestImageInput(includeTests);
    // 基线必须是**上次构建完成的时刻**，不能用 disk.img 的 mtime：
    // guest 每次运行都会写盘（RedoxFS 事务），disk.img 的 mtime 会被推到
    // "比所有源码都新"，于是下一次构建直接 `[REUSE]`，把源码改动全部
    // 丢掉（实测：改完 xhci kmod 后连跑 4 轮，镜像里始终是旧 kmod）。
    // 2s 容差只用于文件系统时间戳粒度。
    const builtAt = typeof stamp.builtAt === 'number' ? stamp.builtAt : 0;
    if (builtAt <= 0) return false;
    // 但"完成时刻"会吞掉**构建进行中**发生的源码改动（二进制已编译完、
    // 编辑时间戳却早于 builtAt，之后永远判为未变）。所以再记录一个
    // 构建开始时采样到的输入 mtime 上界，只有输入没超过它才允许复用。
    // 若构建自身重写了某个输入文件，下一次会多重建一次，再记录新上界
    // ——保守方向，只会多构建，不会用旧镜像。
    const inputsAt = typeof stamp.inputsAt === 'number' ? stamp.inputsAt : 0;
    if (inputsAt <= 0) return false;
    return newest <= builtAt + 2000 && newest <= inputsAt + 2000;
}

function markImageBuilt(profile) {
    try {
        fs.writeFileSync(
            BUILD_STAMP,
            JSON.stringify({ profile, builtAt: Date.now(), inputsAt: imageInputSnapshot }, null, 2) + '\n',
        );
    } catch { /* cache is best-effort */ }
}

function markImageBuilt(profile) {
    try {
        fs.writeFileSync(BUILD_STAMP, JSON.stringify({ profile, builtAt: Date.now() }, null, 2) + '\n');
    } catch { /* cache is best-effort */ }
}
// Keep build-std artifacts separate from the legacy target cache. Cargo does
// not always invalidate a patched libc inside the build-std dependency graph.
const DYNAMIC_BUILD = IMAGE_CONFIG.build.targets.dynamic;
const UUTILS_BUILD = IMAGE_CONFIG.build.targets.uutils;
const UUTILS_TARGET_DIR = path.join(ROOT, UUTILS_BUILD.cargo_target_dir);
const UUTILS_BIN_DIR = path.join(ROOT, UUTILS_BUILD.artifact_dir);
const DYNAMIC_TGT = path.join(ROOT, DYNAMIC_BUILD.target_spec);
const DISK       = path.join(ROOT, process.env.FORMA_DISK_OUT || 'disk.img');
// 镜像变体（例如最小启动链的 service.conf）：变体名进入 profile 与构建戳，
// 避免不同变体互相复用镜像。
const IMAGE_VARIANT = process.env.FORMA_VARIANT || '';
const BUILD_STAMP = path.join(ROOT, `.forma-build-stamp${IMAGE_VARIANT ? '.' + IMAGE_VARIANT : ''}.json`);
const FORCE_BUILD = process.env.FORMA_FORCE_BUILD === '1' || process.argv.includes('--force');
const CACHE_SKIP_DIRS = new Set(['target', '.git', 'node_modules', '.cache', 'esp', 'dist']);
const CACHE_SKIP_FILES = new Set(['rootfs.redox', 'disk.img', '.forma-build-stamp.json']);
const UEFI_DIR   = path.join(ROOT, 'boot', 'loader');
const ESP_DIR    = path.join(UEFI_DIR, 'esp');
const OVMF       = path.join(ROOT, 'third_party', 'ovmf', 'OVMF.fd');
const ESP_QEMU   = ESP_DIR.replace(/\\/g, '/');
const QEMU       = process.env.QEMU || 'qemu-system-x86_64';
// Forma 目标的链接器包装（-pie/-shared 归一、-lc→libsystem、-lcrypt 等）。
// 仓库里只存**可用源码重新生成**的二进制与不含绝对路径的配置；真实路径由本文件
// 在构建时通过 --config 传给 cargo，所以换机器、换盘符、换目录都不用改仓库文件。
const CARGO_CONFIG_DIR = path.join(ROOT, 'userspace', '.cargo');
const FORMA_LINKER = path.join(
    CARGO_CONFIG_DIR,
    process.platform === 'win32' ? 'forma-lld-wrapper.exe' : 'forma-lld-wrapper',
);
const toCargoPath = value => value.replace(/\\/g, '/');
// 供 --config 使用：`target.x86_64-forma.linker="<仓库内绝对路径>"`。
function formaLinkerCargoConfig() {
    return `target.x86_64-forma.linker="${toCargoPath(FORMA_LINKER)}"`;
}
// ---------------------------------------------------------------------------
// fork 依赖的 [patch] 统一写在仓库根 .cargo/config.toml（相对仓库根的路径）。
//
// 历史坑（务必别再犯）：同一 path 包被"两处"patch 时——例如 config 里一处、
// workspace manifest 或 --config 里再来一处，或者共享工具链的 rust-src
// library/Cargo.toml 被手工 patch 成 D:/<某人>/userspace/libs/libc——cargo 的
// -Zbuild-std 解析会把它记成两个源，报
//   package collision in the lockfile: packages libc v0.2.189 (<A>) ... (<B>)
// 其中 <A> 仍是原机器路径，于是仓库"只能在这台电脑编译"。
// 因此：patch 只放在 .cargo/config.toml，构建第三方 crate 时靠 cwd 向上继承；
// `node build.js doctor` 会检查 rust-src 是否被机器路径污染。
// 工具链已在文件顶部按宿主推导（RUSTUP_TOOLCHAIN）。这里只保留 MSVC 守卫：
// rustup 默认宿主常是 MSVC，其 link.exe 与本仓库的 MinGW/rust-lld 链接链冲突。
if (process.platform === 'win32' && /windows-msvc$/i.test(RUSTUP_TOOLCHAIN)) {
    throw new Error(
        `MSVC toolchain is unsupported by this build; use ${'stable-x86_64-pc-windows-gnu'} ` +
        `or set FORMA_RUSTUP_TOOLCHAIN to another *-windows-gnu toolchain`,
    );
}
const DYNAMIC_BUILD_STD_ARGS = [
    '--target', DYNAMIC_TGT,
    '-Zbuild-std=core,alloc,compiler_builtins,std',
    '-Zbuild-std-features=compiler-builtins-mem',
    '-Zjson-target-spec',
];

// --- x86_64-forma + std 的规范化构建环境 -------------------------
// cargo 的 unit 哈希 = target + profile + features + RUSTFLAGS + build.rs
// 观察到的环境变量。同一 CARGO_TARGET_DIR 内只要有一项不同,libc/std 就
// 会整图重编:此前 workspace / forma_std 包 / diskutils 三步各带一套
// flags 与 FORMA_SYSTEM_LIB_DIR/STD_ENV_ARCH,实测在 userspace/target 里
// 留下 8 份 libc(4 份 std 图 + 4 份直接依赖)。三个入口统一走下面
// 的常量/工厂,同一次构建内 libc 只剩"std 图 + 直接依赖"两份。
const DYNAMIC_BASE_RUSTFLAGS = [
    '--cfg curve25519_dalek_backend="serial"',
    '--cfg curve25519_dalek_bits="64"',
    '--cfg feature="precomputed-tables"',
    '--cfg f16_enabled',
    '--cfg backtrace_in_libstd',
    '-C link-arg=-pie',
    '-Z force-unstable-if-unmarked',
].join(' ');
const DYNAMIC_CARGO_TARGET_DIR = path.join(ROOT, 'userspace', 'target');
// libsystem.so 由独立 workspace 产出;build.rs 的 rerun-if-env-changed
// 让"设/不设"或不同路径也变成一次全量重编,故所有入口统一传同一值。
const LIBSYSTEM_LINK_DIR = path.join(
    ROOT, 'userspace', 'libs', 'libsystem', 'target', 'x86_64-forma', 'release',
);

function dynamicRustflags(extra = '') {
    const base = process.env.RUSTFLAGS
        ? `${process.env.RUSTFLAGS} ${DYNAMIC_BASE_RUSTFLAGS}`
        : DYNAMIC_BASE_RUSTFLAGS;
    return extra ? `${base} ${extra}` : base;
}

function dynamicEnv(extra = {}) {
    return {
        ...process.env,
        RUSTC_BOOTSTRAP,
        // build-std 的 std 源码须与 rustc 同 sysroot(prepareToolchain 注释)。
        RUSTC: FORMA_STD_TOOLCHAIN.rustc,
        // std/build.rs 依据 STD_ENV_ARCH 生成架构相关代码。
        STD_ENV_ARCH: 'x86_64',
        // psm (pulled in by stacker/stacksafe) assembles src/arch/x86_64.s as ELF.
        // The host MinGW gcc emits PE objects and fails; point cc-rs at clang
        // in Linux mode for the forma target (both hyphen/underscore spellings).
        CC_x86_64_forma: 'C:/msys64/usr/bin/clang.exe',
        CFLAGS_x86_64_forma: '--target=x86_64-unknown-linux-gnu',
        'CC_x86_64-forma': 'C:/msys64/usr/bin/clang.exe',
        'CFLAGS_x86_64-forma': '--target=x86_64-unknown-linux-gnu',
        FORMA_SYSTEM_LIB_DIR: LIBSYSTEM_LINK_DIR,
        RUSTFLAGS: dynamicRustflags(),
        CARGO_TARGET_DIR: DYNAMIC_CARGO_TARGET_DIR,
        ...extra,
    };
}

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
        for (const directory of [
            UUTILS_BIN_DIR,
            path.join(UUTILS_BIN_DIR, 'bin'),
            path.join(path.dirname(UUTILS_BIN_DIR), 'bin'),
        ]) {
            const candidate = path.join(directory, name);
            if (fs.existsSync(candidate)) return candidate;
        }
    }
    return null;
}
function findShadowBinary() {
    for (const name of ['shadow-rs', 'shadow-rs.exe']) {
        const candidate = path.join(ROOT, SHADOW_BUILD.artifact_dir, name);
        if (fs.existsSync(candidate)) return candidate;
    }
    return null;
}
function findDiskutilsBinary() {
    const dir = path.join(ROOT, DISKUTILS_BUILD.artifact_dir);
    for (const name of ['diskutils', 'diskutils.exe']) {
        const candidate = path.join(dir, name);
        if (fs.existsSync(candidate)) return candidate;
    }
    return null;
}
function declaredEntries(section) {
    return (IMAGE_CONFIG[section]?.list || []).map(entry => ({
        name: (typeof entry === 'object' && entry.build_name) || entryName(entry),
        buildTarget: typeof entry === 'object' && entry.build_target
            ? entry.build_target
            : IMAGE_CONFIG[section]?.build_target,
        sourcePath: typeof entry === 'object' ? entry.source_path : null,
    }));
}
// 由独立 clang 脚本（tools/build_libcxx.js / build_zsh.js）构建、不是 cargo
// 包的程序：不能出现在 cargo `-p` 列表里，但仍要进镜像。
const NON_CARGO_PROGRAMS = new Set([
    'cxxhello', 'cxxstltest', 'cxxiotest', 'cxxtest',
    'zsh', 'chello',
]);
const PACKAGED_PROGRAMS = ['programs', 'tools', 'system_apps', 'user_drivers'].flatMap(declaredEntries);
// 测试程序只在 test profile 进镜像，release 镜像不包含。
const TEST_PROGRAMS = declaredEntries('test_programs');
const FORMA_STD_PACKAGES = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'forma_std')
    .map(entry => entry.name);
const UUTILS_COMMANDS = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'uutils')
    .map(entry => entry.name);
// shadow-utils multicall（third_party/shadow，uutils 同款分发：argv[0]）。
const SHADOW_BUILD = IMAGE_CONFIG.build.targets.shadow;
const SHADOW_COMMANDS = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'shadow')
    .map(entry => entry.name);
// diskutils multicall（本仓包，mount/unmount/mkfs/vol 同名分发：argv[0]）。
const DISKUTILS_BUILD = IMAGE_CONFIG.build.targets.diskutils;
const DISKUTILS_COMMANDS = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'diskutils')
    .map(entry => entry.name);
// FPM 是独立 workspace（fpm/），按 Forma 目标单独构建；程序随镜像进入 /Apps/system/<name>。
const FPM_BUILD = IMAGE_CONFIG.build.targets.forma;
const FPM_COMMANDS = [...PACKAGED_PROGRAMS, ...TEST_PROGRAMS]
    .filter(entry => entry.buildTarget === 'forma')
    .map(entry => entry.name);
const USER_DRIVER_DIR = path.join(ROOT, 'drivers', 'user');
const USER_DRIVER_COMMANDS = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'dynamic' && IMAGE_CONFIG.user_drivers?.list?.some(e => entryName(e) === entry.name || (e.build_name && e.build_name === entry.name)))
    .map(entry => entry.name);
const DYNAMIC_PACKAGES = PACKAGED_PROGRAMS
    .filter(entry => entry.buildTarget === 'dynamic' && !USER_DRIVER_COMMANDS.includes(entry.name))
    .map(entry => entry.name);
// 这些名字由 buildDynamicTests 的独立 project 产出，不是 userspace workspace 的 -p 包。
const DYNAMIC_SPECIAL = ['dynprog', 'dynerror', 'dynlargeimage', 'dynlargesymbols'];
// 构建 std 与 userspace：dynprog/dynerror/dynlargeimage/dynlargesymbols 经 buildDynamicTests 处理。
// 同 workspace 构建，避免重复编译。
const ALL_STD_PACKAGES = [...new Set(
    [...FORMA_STD_PACKAGES, ...DYNAMIC_PACKAGES].filter(name =>
        !['dynprog', 'dynerror', 'dynlargeimage', 'dynlargesymbols'].includes(name)),
)];
let FORMA_STD_TOOLCHAIN;

// -Zbuild-std 的 std 依赖图不继承 workspace [patch]（cargo 警告 "patch was
// not used in the crate graph"），std 会对接上游 libc 而缺少 forma SYS_* 常
// 量；构建 std 时必须显式传入这些补丁。
const PATCH_SOURCES = {
    libc: 'userspace/libs/libc',
    rustix: 'third_party/rustix',
    nix: 'third_party/nix',
    getrandom: 'third_party/getrandom-0.4.3',
};
const cargoPath = value => value.replace(/\\/g, '/');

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
        // RUSTC_BOOTSTRAP=1 让 stable 启用 -Zbuild-std / -Zjson-target-spec。
        // 环境变量优先：父进程已设则继承，不重复设置。
        env = { ...(opts && opts.env ? opts.env : process.env), RUSTC_BOOTSTRAP };
        opts = { ...opts, env };
        if (process.platform === 'win32') {
            const compilerDir = windowsCompilerPath(env);
            if (compilerDir) prependWindowsPath(env, compilerDir);
            args = ['run', RUSTUP_TOOLCHAIN, 'cargo', ...args];
            cmd = 'rustup';
        }
        // userspace/.cargo 上 PATH：config.toml 里的 linker 是裸名
        // (forma-lld-wrapper / gcc)，靠 PATH 解析，不写死安装路径。
        if (fs.existsSync(CARGO_CONFIG_DIR)) prependWindowsPath(env, CARGO_CONFIG_DIR);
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
    console.log('==> [1/3] 构建内核 (release, x86_64-unknown-none)...');
    const offline = process.env.FORMA_OFFLINE === '1' ? ['--offline'] : [];
    const linkFlag = `-C link-arg=-T${KERNEL_LINKER}`;
    const env = {
        ...process.env,
        RUSTFLAGS: process.env.RUSTFLAGS ? `${process.env.RUSTFLAGS} ${linkFlag}` : linkFlag,
    };
    sh('cargo', ['build', '--release', ...offline, '--target', KERNEL_TGT, '--features', 'redoxfs',
        '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec'], { cwd: KERNEL_DIR, env });
}

// kmod 与内核同为 no_std 自定义 target，但要求零重定位：静态 relocation
// model + large code model + no-pie，链接脚本把各 crate 钉在 PML4[300]
// 的 64MB 槽位上。直接调 nightly cargo（不经 rustup 包装），RUSTC 指向
// 同 toolchain 的 rustc；CARGO_TARGET_DIR/RUSTFLAGS 全 crate 一致以共享
// build-std 缓存。
function buildKmods() {
    console.log(`==> 构建内核模块 kmods (${KMOD_NAMES.length} 个, 零重定位固定基址)...`);
    const kmodEnv = {
        ...process.env,
        CARGO_TARGET_DIR: path.join(KMODS_DIR, 'target'),
        RUSTC: process.env.FORMA_RUSTC,
        RUSTFLAGS: '-C relocation-model=static -C code-model=large -C link-arg=-no-pie',
    };
    for (const name of KMOD_NAMES) {
        sh(process.env.FORMA_CARGO, [
            'build', '--release',
            ...(process.env.FORMA_OFFLINE === '1' ? ['--offline'] : []),
            '--target', KERNEL_TGT,
            '-Zbuild-std=core,alloc,compiler_builtins',
            '-Zbuild-std-features=compiler-builtins-mem',
            '-Zjson-target-spec',
        ], { cwd: path.join(KMODS_DIR, name), env: kmodEnv });
        requireFile(path.join(KMOD_TGT_DIR, `${name}_kmod`), `kmod ${name}`);
    }
}

function buildBootloader() {
    console.log('==> Build UEFI bootloader (release, x86_64-unknown-uefi)...');
    sh('cargo', [
        'build', '--release', '--target', 'x86_64-unknown-uefi',
        // Rebuild core/compiler_builtins for the UEFI target so Rust's f16
        // formatting paths resolve their half-float intrinsics under rust-lld.
        '-Zbuild-std=core,alloc,compiler_builtins',
        '-Zbuild-std-features=compiler-builtins-mem',
    ], { cwd: UEFI_DIR, env: { ...process.env, RUSTUP_TOOLCHAIN } });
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
    // 引导关键 .kmod 与 kernel.elf 同目录（boot/loader 的回退链第一站）。
    for (const name of KMOD_BOOT_CRITICAL) {
        const source = path.join(KMOD_TGT_DIR, `${name}_kmod`);
        requireFile(source, `kmod ${name}`);
        const destination = path.join(ESP_DIR, 'EFI', 'FormaOS', `${name}.kmod`);
        fs.copyFileSync(source, destination);
    }
    // 清单与模块同目录：loader 只按清单装载，不再硬编码模块名。
    fs.writeFileSync(
        path.join(ESP_DIR, 'EFI', 'FormaOS', 'kmods.manifest'),
        KMOD_MANIFEST.text(ROOT, IMAGE_CONFIG),
    );
}

function doCheck() {
    checkArch();
    console.log('==> Check PIE kernel...');
    sh('cargo', ['check', '--release', '--target', KERNEL_TGT, '--features', 'redoxfs',
        '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec'], { cwd: KERNEL_DIR });
    console.log('==> Check UEFI bootloader...');
    sh('cargo', [
        'check', '--release', '--target', 'x86_64-unknown-uefi',
        '-Zbuild-std=core,alloc,compiler_builtins',
        '-Zbuild-std-features=compiler-builtins-mem',
    ], { cwd: UEFI_DIR });
}

function buildFpm() {
    if (FPM_COMMANDS.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> Build fpm (${FPM_COMMANDS.join(', ')}) for Forma target...`);
    const args = [
        'build', '--release',
        '--manifest-path', path.join(ROOT, 'packages', 'fpm', 'Cargo.toml'),
        '--target', path.join(ROOT, FPM_BUILD.target_spec),
        '-Zbuild-std=core,alloc,compiler_builtins,std',
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
        '--config', formaLinkerCargoConfig(),
        '-p', 'fpm-cli', '--bins',
    ];
    // fpm 是独立 workspace，其 fork patch 写在 packages/fpm/Cargo.toml 里
    // （cargo 的 [patch] 不跨 manifest）；这里不再重复 --config 注入。
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    sh('cargo', args, {
        cwd: path.join(ROOT, 'packages', 'fpm'),
        env: dynamicEnv({
            RUSTUP_TOOLCHAIN,
            CARGO_TARGET_DIR: path.join(ROOT, FPM_BUILD.cargo_target_dir),
        }),
    });
    for (const name of FPM_COMMANDS) {
        requireFile(path.join(ROOT, FPM_BUILD.artifact_dir, name), `fpm program ${name}`);
    }
}

function buildUserDrivers() {
    if (USER_DRIVER_COMMANDS.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> Build user drivers (${USER_DRIVER_COMMANDS.join(', ')})...`);
    const args = [
        'build', '--release',
        '--manifest-path', path.join(USER_DRIVER_DIR, 'Cargo.toml'),
        '--target', DYNAMIC_TGT,
        '-Zbuild-std=core,alloc,compiler_builtins,std',
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
        '--config', formaLinkerCargoConfig(),
        '-p', 'usbdrv',
    ];
    // drivers/user 是独立 workspace，fork patch 在其根 manifest 里（见该文件）。
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    sh('cargo', args, {
        cwd: USER_DRIVER_DIR,
        env: dynamicEnv({
            RUSTUP_TOOLCHAIN,
            CARGO_TARGET_DIR: path.join(USER_DRIVER_DIR, 'target'),
        }),
    });
}

function buildUserspace({ skipUutils = false } = {}) {
    // LibOS 与 userspace workspace 独立；workspace 内含 libsystem/dynlinker/dynrt/alloc。
    console.log('==> [2/3] 构建 LibOS + Userspace (release, Forma std)...');
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    // Parallel build/link: the concurrent Windows GNU lld crash does not
    // reproduce on the nightly-2026-09-16 toolchain, so CARGO_BUILD_JOBS
    // is uncapped everywhere.
    const legacyExcludes = [
        ...FORMA_STD_PACKAGES,
        ...UUTILS_COMMANDS,
        ...DYNAMIC_PACKAGES,
        ...DISKUTILS_COMMANDS,
        ...FPM_COMMANDS,
        ...USER_DRIVER_COMMANDS,
        'diskutils',
        'forma-std-app',
        // forma-std-app 聚合 forma-std 工作区构建入口；futextest / ipctest 为 std 层回归程序。
        'futextest', 'ipctest',
    ];
    // 干净构建(无 target 残留)时,workspace 成员的 build.rs 依赖
    // libsystem/dynlib 的产出(-L 指向其 deps)——必须先于 workspace
    // 构建,否则并行竞态下 build.rs 找不到目录,发空 -L 报
    // "empty search path given via -L"(实测 dynlargesymbols)。
    // 首轮没有 libsystem.so 时,-lsystem 必然失败（libc 的 build.rs 要链接它，
    // 而它正是本轮产物）：用 FORMA_LIBC_SKIP_SYSTEM_LINK 跳过这层自引用，
    // 否则"新机器/干净克隆"永远编不出 libsystem.so。
    buildDynamicTests(p => {
        const cwd = (p.cwd || '').replace(/\\/g, '/');
        return cwd === 'userspace/libs/dynlib' || cwd === 'userspace/libs/libsystem';
    }, { FORMA_LIBC_SKIP_SYSTEM_LINK: '1' }, { forceStd: true });
    sh('cargo', [
        'build', '--release', '--workspace',
        ...legacyExcludes.flatMap(name => ['--exclude', name]),
        // 链接器由仓库内 wrapper 承担：路径在构建期注入，仓库配置里只留裸名。
        '--config', formaLinkerCargoConfig(),
        ...DYNAMIC_BUILD_STD_ARGS,
    ], {
        cwd: USER_DIR,
        env: dynamicEnv({
            RUSTUP_TOOLCHAIN,
        }),
    });
    // 构建 userspace：libsystem/dynlinker/dynrt/alloc 等子 crate + 程序。
    buildDynamicTests();
    buildFormaStdPackages(ALL_STD_PACKAGES);
    if (!skipUutils) buildUutils();
    buildShadow();
    buildDiskutils();
    buildSudoRs();
    buildFpm();
    buildUserDrivers();
}

// fork 依赖在 install 路径必须显式 patch：cargo install 的 cwd 是自己的临时
// 目录，仓库根 .cargo/config.toml 继承不到（source 替换与 [patch] 一起失效），
// 会拉到上游 libc 0.2.189 —— 该版本没有 os=forma 的 cfg 分支，编译报
// `unresolved import unistd`。crates.io 与 ustc 镜像两种源都写，避免换源后失配。
const FORK_PATCH_CRATES = [
    ['libc', 'userspace/libs/libc'],
    ['rustix', 'third_party/rustix'],
    ['nix', 'third_party/nix'],
    ['getrandom', 'third_party/getrandom-0.4.3'],
    ['uucore', 'third_party/uucore-0.12.0'],
];
function forkPatchConfigArgs() {
    const out = [];
    for (const [name, rel] of FORK_PATCH_CRATES) {
        const abs = path.join(ROOT, rel).replace(/\\/g, '/');
        out.push('--config', `patch.crates-io.${name}.path="${abs}"`);
        out.push('--config', `patch."sparse+https://mirrors.ustc.edu.cn/crates.io-index/".${name}.path="${abs}"`);
    }
    return out;
}

function buildUutils() {
    if (UUTILS_COMMANDS.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> Build uutils coreutils (crates.io): ${UUTILS_COMMANDS.join(', ')}...`);
    // Install directly from crates.io �?no vendored tree. cargo install
    // builds coreutils' own multi-call binary and places it under --root/bin.
    const binDir = path.join(UUTILS_BIN_DIR, '..');
    fs.mkdirSync(binDir, { recursive: true });
    const cargoPath = value => value.replace(/\\/g, '/');
    const args = [
        'install', 'coreutils@0.12.0',
        '--target', DYNAMIC_TGT,
        '--no-default-features',
        '--root', path.dirname(UUTILS_BIN_DIR),
        '--bin', 'coreutils',
        '--config', 'profile.release.lto=true',
        '--config', formaLinkerCargoConfig(),
        // `cargo install` 会切到自己的临时目录，仓库根 .cargo/config.toml 的
        // source 替换与 [patch] 都不生效（实测直接拉上游 libc 0.2.189，而它没有
        // os=forma 分支，编译报 unresolved import `unistd`）。所以这里显式注入。
        ...forkPatchConfigArgs(),
        '--features', UUTILS_COMMANDS.join(','),
        '-Zbuild-std=core,compiler_builtins,std,panic_abort',
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
        '--force',
    ];
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    const runtimeExports = [
        'memcpy', 'memmove', 'memset', '__udivti3', '__umodti3',
        '__floatuntidf', '__powidf2', 'floor', 'ceil', 'trunc', 'round', 'truncf',
    ].map(name => `-C link-arg=--export-dynamic-symbol=${name}`).join(' ');
    const runtimeAllowUndefined = '-C link-arg=--unresolved-symbols=ignore-all';
    sh(FORMA_STD_TOOLCHAIN.cargo, args, {
        cwd: ROOT,
        env: {
            ...process.env,
            RUSTC_BOOTSTRAP,
            RUSTC: FORMA_STD_TOOLCHAIN.rustc,
            STD_ENV_ARCH: 'x86_64',
        // psm (pulled in by stacker/stacksafe) assembles src/arch/x86_64.s as ELF.
        // The host MinGW gcc emits PE objects and fails; point cc-rs at clang
        // in Linux mode for the forma target (both hyphen/underscore spellings).
        CC_x86_64_forma: 'C:/msys64/usr/bin/clang.exe',
        CFLAGS_x86_64_forma: '--target=x86_64-unknown-linux-gnu',
        'CC_x86_64-forma': 'C:/msys64/usr/bin/clang.exe',
        'CFLAGS_x86_64-forma': '--target=x86_64-unknown-linux-gnu',
            FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libs', 'libsystem', 'target', 'x86_64-forma', 'release'),
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined,
            CARGO_TARGET_DIR: UUTILS_TARGET_DIR,
        },
    });
}

// shadow-utils（uutils/shadow）：**不 vendor**。构建时从 GitHub release
// 拉 pristine tarball → 校验 sha256 → 应用 patches/shadow/*.patch（仅
// manifest 级：uucore 0.12、passwd 去 landlock）→ multicall shadow-rs。
// 运行时适配全部在 patch 层：rustix fork（getrandom/DumpableBehavior/
// xattr 的 forma backend）、libc fork（net 常量/utmpx/getauxval/pty）、
// libsystem crypt(3)。账号文件走 /etc/*→/Config/accounts/* 内核映射；
// 工具的账号文件锁（rustix fcntl_lock）落在内核记录锁上。
const SHADOW_TAG = '0.5.0';
// pristine tarball 校验和（codeload 生成；换 tag 时同步更新）。
const SHADOW_TARBALL_SHA256 = '72eaa54a666c715fed9ef9f642552a8e7e5ae7b3a7d30bd76ec0bd31c4f65a17';
const SHADOW_CACHE = path.join(ROOT, 'third_party', '.cache');
const SHADOW_SRC = path.join(SHADOW_CACHE, `shadow-${SHADOW_TAG}`);
function prepareShadowSource() {
    // 就绪判定用 marker（解包+patch 全部完成后才写）；半现场自动重建。
    const shadowRev = 'v2'; // patch 集变更时递增，强制重新解包+打补丁
    const shadowMarker = path.join(SHADOW_SRC, '.forma-patched');
    if (fs.existsSync(shadowMarker) && fs.readFileSync(shadowMarker, 'utf8').trim() === shadowRev) return SHADOW_SRC;
    fs.mkdirSync(SHADOW_CACHE, { recursive: true });
    const tarball = path.join(SHADOW_CACHE, `shadow-${SHADOW_TAG}.tar.gz`);
    if (!fs.existsSync(tarball)) {
        console.log(`==> Download shadow ${SHADOW_TAG} source tarball...`);
        const r = cp.spawnSync('curl', ['-sL', '-f', '-o', tarball,
            `https://codeload.github.com/uutils/shadow/tar.gz/refs/tags/${SHADOW_TAG}`],
            { encoding: 'utf8' });
        if (r.status !== 0 || !fs.existsSync(tarball)) {
            throw new BuildError(`shadow ${SHADOW_TAG} tarball download failed (exit ${r.status})`);
        }
    }
    if (SHADOW_TARBALL_SHA256) {
        const actual = crypto.createHash('sha256').update(fs.readFileSync(tarball)).digest('hex');
        if (actual !== SHADOW_TARBALL_SHA256) {
            throw new BuildError(`shadow tarball sha256 mismatch: got ${actual}, want ${SHADOW_TARBALL_SHA256}`);
        }
    }
    console.log(`==> Extract shadow source + apply Forma manifest patch...`);
    // 残缺解包现场先清掉（上次 tar 失败可能留下半个目录）。
    fs.rmSync(SHADOW_SRC, { recursive: true, force: true });
    // MinGW tar 把 `D:\` 解析成远程主机名：cwd 切到缓存目录用裸文件名。
    const r2 = cp.spawnSync('tar', ['-xzf', `shadow-${SHADOW_TAG}.tar.gz`], { cwd: SHADOW_CACHE, encoding: 'utf8' });
    if (r2.status !== 0) throw new BuildError(`shadow tarball extract failed: ${r2.stderr}`);
    // manifest patch 用确定性字符串替换（嵌套仓库里 git apply 行为不可靠：
    // 路径解析飘到外层 formasrc 仓库根且 exit 0 零改动）。patch 文件保留在
    // patches/shadow/ 供上游提交参考。
    const patchReplace = (file, from, to) => {
        const p = path.join(SHADOW_SRC, file);
        const text = fs.readFileSync(p, 'utf8');
        if (!text.includes(from)) {
            throw new BuildError(`shadow manifest patch: expected text not found in ${file}`);
        }
        fs.writeFileSync(p, text.replace(from, to));
    };
    patchReplace('Cargo.toml', 'uucore = "0.11"', 'uucore = "0.12"');
    patchReplace('src/uu/passwd/Cargo.toml',
        'shadow-core = { workspace = true, features = ["landlock"] }',
        'shadow-core = { workspace = true }');
    // 路径常量本地化：上游硬编码 POSIX /etc/*，Forma 正式布局为 /Config。
    // 只替换路径字符串字面量（前缀整串替换，.lock/.tmp 子路径自然跟随），
    // 打印与落盘目录一致；程序逻辑零改动。替换后不再依赖内核 /etc 兼容别名。
    const shadowPathMap = [
        ['/etc/default/useradd', '/Config/default/useradd'],
        ['/etc/gshadow', '/Config/accounts/gshadow'],
        ['/etc/shadow', '/Config/accounts/shadow'],
        ['/etc/passwd', '/Config/accounts/passwd'],
        ['/etc/group', '/Config/accounts/group'],
        ['/etc/login.defs', '/Config/login.defs'],
        ['/etc/skel', '/Home/skel'],
        ['/etc/shells', '/Config/shells'],
        ['/etc/.pwd.lock', '/Config/accounts/.pwd.lock'],
        ['/etc/subuid', '/Config/accounts/subuid'],
        ['/etc/subgid', '/Config/accounts/subgid'],
    ];
    const localizePaths = (dir) => {
        for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
            const p = path.join(dir, e.name);
            if (e.isDirectory()) {
                localizePaths(p);
            } else if (e.name.endsWith('.rs')) {
                let text = fs.readFileSync(p, 'utf8');
                const orig = text;
                for (const [from, to] of shadowPathMap) text = text.split(from).join(to);
                if (text !== orig) fs.writeFileSync(p, text);
            }
        }
    };
    localizePaths(path.join(SHADOW_SRC, 'src', 'shadow-core', 'src'));
    localizePaths(path.join(SHADOW_SRC, 'src', 'uu'));
    localizePaths(path.join(SHADOW_SRC, 'src', 'bin'));
    // 上游提交的 Cargo.lock 钉着 uucore 0.11；manifest 已升 0.12，删 lock
    // 让 cargo 按新 manifest 解析（否则 rustix/net 会随 0.11 混进来）。
    fs.rmSync(path.join(SHADOW_SRC, 'Cargo.lock'), { force: true });
    fs.writeFileSync(shadowMarker, shadowRev);
    bumpMtimes(SHADOW_SRC);
    return SHADOW_SRC;
}

// sudo-rs（crates.io 0.2.15，.crate 拉取 + patch，不 vendor）：sudo/su 双
// bin。认证 = patches/sudo-rs/sys_forma.rs 进程内 PAM backend（cfg_attr
// 注册，上游主逻辑零改动）：读 /Config/accounts/shadow + crypt(3) 校验，
// chauthtok 经 .pwd.lock 互斥写回。部署 = /Apps/system + init 首启 chmod
// 4755（S_ISUID，内核 DAC exec 位切换承担提权）。
const SUDO_RS_VERSION = '0.2.15';
const SUDO_RS_TARBALL_SHA256 = '2feba7868bd3c057f8362302112d00a18fd6ff458baa3c779c9254b761052a87';
const SUDO_RS_SRC = path.join(ROOT, 'third_party', '.cache', `sudo-rs-${SUDO_RS_VERSION}`);
// tar 解包会把 mtime 重置为归档内时间（早于既有产物）→ cargo 指纹认为
// 无变化而跳过重编译。patch 后强制 bump 全部源文件 mtime。
const bumpMtimes = (dir) => {
    const now = new Date();
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
        const p = path.join(dir, e.name);
        if (e.isDirectory()) bumpMtimes(p);
        else fs.utimesSync(p, now, now);
    }
    fs.utimesSync(dir, now, now);
};

function prepareSudoRsSource() {
    const sudoRev = 'v3'; // patch 集变更时递增
    const sudoMarker = path.join(SUDO_RS_SRC, '.forma-patched');
    if (fs.existsSync(sudoMarker) && fs.readFileSync(sudoMarker, 'utf8').trim() === sudoRev) return SUDO_RS_SRC;
    fs.mkdirSync(path.join(ROOT, 'third_party', '.cache'), { recursive: true });
    const crateFile = path.join(ROOT, 'third_party', '.cache', `sudo-rs-${SUDO_RS_VERSION}.crate`);
    if (!fs.existsSync(crateFile)) {
        console.log(`==> Download sudo-rs ${SUDO_RS_VERSION} crate...`);
        const r = cp.spawnSync('curl', ['-sL', '-f', '-A', 'forma-build', '-o', crateFile,
            `https://crates.io/api/v1/crates/sudo-rs/${SUDO_RS_VERSION}/download`], { encoding: 'utf8' });
        if (r.status !== 0 || !fs.existsSync(crateFile)) {
            throw new BuildError(`sudo-rs crate download failed (exit ${r.status})`);
        }
    }
    const actual = crypto.createHash('sha256').update(fs.readFileSync(crateFile)).digest('hex');
    if (actual !== SUDO_RS_TARBALL_SHA256) {
        throw new BuildError(`sudo-rs crate sha256 mismatch: got ${actual}, want ${SUDO_RS_TARBALL_SHA256}`);
    }
    console.log('==> Extract sudo-rs source + apply Forma patches...');
    fs.rmSync(SUDO_RS_SRC, { recursive: true, force: true });
    const r2 = cp.spawnSync('tar', ['-xzf', `sudo-rs-${SUDO_RS_VERSION}.crate`],
        { cwd: path.dirname(crateFile), encoding: 'utf8' });
    if (r2.status !== 0) throw new BuildError(`sudo-rs crate extract failed: ${r2.stderr}`);
    // patch 1：注册 sys_forma.rs PAM backend（cfg_attr 门控走 target_os=forma）。
    const modRs = path.join(SUDO_RS_SRC, 'src', 'pam', 'mod.rs');
    let modText = fs.readFileSync(modRs, 'utf8');
    if (!modText.includes('sys_forma.rs')) {
        const anchor = '#[cfg_attr(target_os = "freebsd", path = "sys_openpam.rs")]';
        if (!modText.includes(anchor)) throw new BuildError('sudo-rs pam/mod.rs: cfg_attr anchor not found');
        modText = modText.replace(anchor,
            `${anchor}\n#[cfg_attr(target_os = "forma", path = "sys_forma.rs")]`);
        fs.writeFileSync(modRs, modText);
    }
    // patch 2：backend 文件本体（patches/sudo-rs/ 入库）。
    fs.copyFileSync(path.join(ROOT, 'patches', 'sudo-rs', 'sys_forma.rs'),
        path.join(SUDO_RS_SRC, 'src', 'pam', 'sys_forma.rs'));
    const patchReplace = (file, from, to) => {
        const p2 = path.join(SUDO_RS_SRC, file);
        let t2 = fs.readFileSync(p2, 'utf8');
        if (!t2.includes(from)) throw new BuildError(`sudo-rs patch: anchor not found in ${file}`);
        fs.writeFileSync(p2, t2.replace(from, to));
    };
    // 非-linux 目标的默认管理员组是 BSD "wheel"；FormaOS 组文件用 root。
    patchReplace('src/common/resolve.rs',
        'target_group = Group::from_name(if cfg!(target_os = "linux") {\n                c"root"\n            } else {\n                c"wheel"\n            })?;',
        'target_group = Group::from_name(c"root")?;');
    // patch 3：总闸放行 forma（sudo-rs 只声明 linux/freebsd；FormaOS 经
    // patch 层提供全部依赖面，门控走 target_os=forma）。
    const sysMod = path.join(SUDO_RS_SRC, 'src', 'system', 'mod.rs');
    let sysText = fs.readFileSync(sysMod, 'utf8');
    if (!sysText.includes('target_os = "forma"')) {
        const gateAnchor = '#[cfg(not(any(target_os = "freebsd", target_os = "linux")))]';
        if (!sysText.includes(gateAnchor)) throw new BuildError('sudo-rs system/mod.rs: gate anchor not found');
        sysText = sysText.replace(gateAnchor,
            '#[cfg(not(any(target_os = "freebsd", target_os = "linux", target_os = "forma")))]');
        // patch 4：Process 的 forma backend——tty 设备 ID 不可得（返回 None，
        // tty 匹配退化），进程起始时间按 0 处理（timestamp 不按重启失效）。
        const formaImpl = `

// FormaOS backend：无 procfs/sysctl 依赖面。
#[cfg(target_os = "forma")]
impl Process {
    pub fn tty_device_id(_pid: WithProcess) -> std::io::Result<Option<DeviceId>> {
        Ok(None)
    }
    pub fn starting_time(_pid: WithProcess) -> std::io::Result<ProcessCreateTime> {
        Ok(ProcessCreateTime::new(0, 0))
    }
}`;
        sysText = sysText + formaImpl;
        fs.writeFileSync(sysMod, sysText);
    }
    fs.writeFileSync(sudoMarker, sudoRev);
    bumpMtimes(SUDO_RS_SRC);
    return SUDO_RS_SRC;
}
function buildSudoRs() {
    if (!PACKAGED_PROGRAMS.some(entry => entry.buildTarget === 'sudo-rs')) return;
    const sudoSrc = prepareSudoRsSource();
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log('==> Build sudo-rs (sudo + su)...');
    const cargoPath = value => value.replace(/\\/g, '/');
    const args = [
        'build', '--release',
        '--target', DYNAMIC_TGT,
        '--bin', 'sudo',
        '--bin', 'su',
        '--config', 'profile.release.lto=true',
        '--config', formaLinkerCargoConfig(),
        // fork patch 由仓库根 .cargo/config.toml 统一提供，这里不再重复注入。
        '-Zbuild-std=core,compiler_builtins,std,panic_abort',
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
    ];
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    const runtimeExports = [
        'memcpy', 'memmove', 'memset', '__udivti3', '__umodti3',
        '__floatuntidf', '__powidf2', 'floor', 'ceil', 'trunc', 'round', 'truncf',
    ].map(name => `-C link-arg=--export-dynamic-symbol=${name}`).join(' ');
    const runtimeAllowUndefined = '-C link-arg=--unresolved-symbols=ignore-all';
    sh(FORMA_STD_TOOLCHAIN.cargo, args, {
        cwd: sudoSrc,
        env: {
            ...process.env,
            RUSTC_BOOTSTRAP,
            RUSTC: FORMA_STD_TOOLCHAIN.rustc,
            STD_ENV_ARCH: 'x86_64',
        // psm (pulled in by stacker/stacksafe) assembles src/arch/x86_64.s as ELF.
        // The host MinGW gcc emits PE objects and fails; point cc-rs at clang
        // in Linux mode for the forma target (both hyphen/underscore spellings).
        CC_x86_64_forma: 'C:/msys64/usr/bin/clang.exe',
        CFLAGS_x86_64_forma: '--target=x86_64-unknown-linux-gnu',
        'CC_x86_64-forma': 'C:/msys64/usr/bin/clang.exe',
        'CFLAGS_x86_64-forma': '--target=x86_64-unknown-linux-gnu',
            FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libs', 'libsystem', 'target', 'x86_64-forma', 'release'),
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined,
            // shadow/sudo/uutils 各自的 workspace 根不同 → cargo profile
            // 哈希不同(实测 3 组),共用 target dir 无法复用 std/libc,
            // 保持各自独立目录。
            CARGO_TARGET_DIR: path.join(ROOT, 'third_party', '.cache', 'sudo-rs-target'),
        },
    });
}
function buildDiskutils() {
    if (DISKUTILS_COMMANDS.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> Build diskutils (multicall): ${DISKUTILS_COMMANDS.join(', ')}...`);
    sh(FORMA_STD_TOOLCHAIN.cargo, [
        'build', '--release',
        '--target', DYNAMIC_TGT,
        '-p', 'diskutils',
        '-Zbuild-std=core,compiler_builtins,std,panic_abort',
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
        '--config', formaLinkerCargoConfig(),
    ], {
        cwd: USER_DIR,
        // 与 workspace / forma_std 包同一套 flags+env:复用已编好的
        // std/libc,否则这一步会把两者整图重编一遍。
        env: dynamicEnv(),
    });
}
function buildShadow() {
    if (SHADOW_COMMANDS.length === 0) return;
    const shadowSrc = prepareShadowSource();
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> Build shadow-utils (multicall): ${SHADOW_COMMANDS.join(', ')}...`);
    const cargoPath = value => value.replace(/\\/g, '/');
    const args = [
        'build', '--release',
        '--target', DYNAMIC_TGT,
        '--bin', 'shadow-rs',
        '--no-default-features',
        '--features', SHADOW_COMMANDS.join(','),
        '--config', 'profile.release.lto=true',
        // 缓存目录向上没有 userspace/.cargo 的 target linker 配置，显式给
        // forma-lld-wrapper（-lcrypt→-lsystem、-pie 丢弃等都在 wrapper 里）。
        '--config', formaLinkerCargoConfig(),
        // fork patch 由仓库根 .cargo/config.toml 统一提供，这里不再重复注入。
        '-Zbuild-std=core,compiler_builtins,std,panic_abort',
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
    ];
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    const runtimeExports = [
        'memcpy', 'memmove', 'memset', '__udivti3', '__umodti3',
        '__floatuntidf', '__powidf2', 'floor', 'ceil', 'trunc', 'round', 'truncf',
    ].map(name => `-C link-arg=--export-dynamic-symbol=${name}`).join(' ');
    const runtimeAllowUndefined = '-C link-arg=--unresolved-symbols=ignore-all';
    sh(FORMA_STD_TOOLCHAIN.cargo, args, {
        cwd: shadowSrc,
        env: {
            ...process.env,
            RUSTC_BOOTSTRAP,
            RUSTC: FORMA_STD_TOOLCHAIN.rustc,
            STD_ENV_ARCH: 'x86_64',
        // psm (pulled in by stacker/stacksafe) assembles src/arch/x86_64.s as ELF.
        // The host MinGW gcc emits PE objects and fails; point cc-rs at clang
        // in Linux mode for the forma target (both hyphen/underscore spellings).
        CC_x86_64_forma: 'C:/msys64/usr/bin/clang.exe',
        CFLAGS_x86_64_forma: '--target=x86_64-unknown-linux-gnu',
        'CC_x86_64-forma': 'C:/msys64/usr/bin/clang.exe',
        'CFLAGS_x86_64-forma': '--target=x86_64-unknown-linux-gnu',
            FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libs', 'libsystem', 'target', 'x86_64-forma', 'release'),
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined,
            CARGO_TARGET_DIR: path.join(ROOT, SHADOW_BUILD.cargo_target_dir),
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
        // patch 由 userspace/Cargo.toml 的 [patch.crates-io] 负责（相对路径）；
        // 不要再叠加 --config patch，否则同一 path 包会被记成两个源。
        // std 依赖 backtrace/gimli；object/addr2line 经 backtrace feature 引入。
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
        '--config', formaLinkerCargoConfig(),
    ];
    for (const name of selected) args.push('-p', name);
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    sh(FORMA_STD_TOOLCHAIN.cargo, args, {
        cwd: USER_DIR,
        // 与 workspace / diskutils 同一套 flags+env(见 DYNAMIC_BASE_RUSTFLAGS
        // 注释):libc/std 直接命中缓存,不再重编。
        env: dynamicEnv(),
    });
}

    // Build only selected workspace packages; shared dynrt dependencies remain
// available while unrelated user programs are skipped.
function buildUserspacePackages(packages, { skipUutils = false, guiOnly = false } = {}) {
    const selected = [...new Set(packages)].filter(Boolean);
    if (selected.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    // legacy = 独立 workspace 包;shadow/sudo-rs 条目(chpasswd/useradd/sudo 等)
    // 走 third_party 专用构建流,不是 workspace 成员,混进 -p 会报
    // "package ID specification ... did not match any packages"。
    const legacy = selected.filter(name =>
        !NON_CARGO_PROGRAMS.has(name)
        && !FORMA_STD_PACKAGES.includes(name)
        && !UUTILS_COMMANDS.includes(name)
        && !DYNAMIC_PACKAGES.includes(name)
        && !DYNAMIC_SPECIAL.includes(name)
        && !SHADOW_COMMANDS.includes(name)
        && !DISKUTILS_COMMANDS.includes(name)
        && !FPM_COMMANDS.includes(name)
        && !USER_DRIVER_COMMANDS.includes(name)
        && !PACKAGED_PROGRAMS.some(p => p.name === name && p.buildTarget === 'sudo-rs')
    );
    // AppKit 形态：GUI app 由 buildGuiAppsDynamic() 以 prefer-dynamic 单独构建
    // （见 doGuiBuild），这里不再处理。
    const legacyRest = legacy;
    if (legacyRest.length > 0) {
        console.log(`==> [2/3] Build selected userspace packages: ${legacyRest.join(', ')}...`);
    }
    const args = ['build', '--release', ...DYNAMIC_BUILD_STD_ARGS, '--config', formaLinkerCargoConfig()];
    for (const name of legacyRest) args.push('-p', name);
    // 干净构建时 libs(libsystem/dynlib)须先于依赖其 -L 的包(见 buildUserspace)
    buildDynamicTests(p => {
        const cwd = (p.cwd || '').replace(/\\/g, '/');
        return cwd === 'userspace/libs/dynlib' || cwd === 'userspace/libs/libsystem';
    });
    if (legacyRest.length > 0) {
        sh('cargo', args, {
            cwd: USER_DIR,
            // 与 buildUserspace 同一套 flags+env(缓存共享)。
            env: dynamicEnv({
                RUSTUP_TOOLCHAIN,
            }),
        });
    }
    // [3/3] 内核构建完成；清理临时产物后打包 disk.img。
    buildDynamicTests();
    buildFormaStdPackages(selected.filter(name => ALL_STD_PACKAGES.includes(name)));
    if (!skipUutils && selected.some(name => UUTILS_COMMANDS.includes(name))) buildUutils();
    if (selected.some(name => SHADOW_COMMANDS.includes(name))) buildShadow();
    if (selected.some(name => DISKUTILS_COMMANDS.includes(name))) buildDiskutils();
    if (selected.some(entry => PACKAGED_PROGRAMS.some(p => p.name === entry && p.buildTarget === 'sudo-rs'))) buildSudoRs();
    // GUI 快速档：fpm 独立 workspace、用户驱动都不参与 GUI 迭代，跳过。
    if (!guiOnly) {
        buildFpm();
        buildUserDrivers();
    }
}

function buildDynamicTests(projectFilter, extraEnv, options) {
    const forceStd = Boolean(options && options.forceStd);
    console.log('==> [3/3] 构建内核 (release, x86_64-unknown-none)...');
    for (const project of IMAGE_CONFIG.build?.dynamic_projects || []) {
        if (project.enabled === false) continue;
        if (projectFilter && !projectFilter(project)) continue;
        // The loader and probe libraries are no_std. Dynamic std smoke tests
        // explicitly opt into the Forma-patched Rust std below.
        const args = [
            'build', '--release', '--target', DYNAMIC_TGT,
            (project.build_std || forceStd)
                ? '-Zbuild-std=core,compiler_builtins,std,panic_abort'
                : '-Zbuild-std=core,alloc,compiler_builtins',
            '-Zbuild-std-features=compiler-builtins-mem',
            '-Zjson-target-spec',
            // 链接器路径在构建期注入（仓库配置只写裸名，见 formaLinkerCargoConfig）。
            '--config', formaLinkerCargoConfig(),
        ];
        if (project.package) args.push('-p', project.package);
        // 条目的 manifest 之前没被用上，导致 cwd=userspace 的条目实际构建整个
        // workspace（含 std 依赖的 crate），在 core/alloc-only 的 build-std 下必炸。
        if (project.manifest) args.push('--manifest-path', path.join(ROOT, project.manifest));
        if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
        // Some dynamic projects invoke the prepared stable Cargo directly,
        // bypassing `sh('cargo', ...)`; keep the build-std gate explicit.
        const env = { ...process.env, RUSTC_BOOTSTRAP, STD_ENV_ARCH: 'x86_64', ...(extraEnv || {}) };
        for (const [key, value] of Object.entries(project.env || {})) {
            if (key === 'RUSTFLAGS_APPEND') env.RUSTFLAGS = `${env.RUSTFLAGS || ''} ${value}`.trim();
            // 编译器/编译参数变量（CC_*/CFLAGS_*/CPPFLAGS_*）里的值是命令行参数，
            // 不是路径；早前一律 path.join(ROOT, value) 会把 "--target=..." 变成
            // "D:\formasrc\--target=..."，cc-rs 直接收到坏参数（psm 组装失败）。
            else if (/^(CC|CXX|AR|CFLAGS|CPPFLAGS|CXXFLAGS)_/.test(key)) env[key] = value;
            else env[key] = path.isAbsolute(value) ? value : path.join(ROOT, value);
        }
        if (project.build_std || forceStd) {
            FORMA_STD_TOOLCHAIN ||= prepareToolchain();
            env.RUSTC = FORMA_STD_TOOLCHAIN.rustc;
            env.CARGO_TARGET_DIR = path.join(ROOT, DYNAMIC_BUILD.artifact_dir, '..', '..');
            // build-std 的 std 依赖图与 workspace 共用同一份 patch：
            // 它们写在 userspace/Cargo.toml 的 [patch.crates-io] 里（相对路径），
            // 不再用 --config 注入——config patch 与 manifest patch 同时存在时，
            // cargo 会把同一个 path 包记成两个源并报 lockfile collision。
            void PATCH_SOURCES;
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
        if (project.post_build?.export_symbols) {
            exportElfDynamicSymbols(
                path.join(ROOT, project.post_build.artifact),
                project.post_build.export_symbols,
            );
        }
        if (project.post_build?.symbol_manifest) {
            // 导入/导出改名完成后校验清单：两块各自排序、无重复、
            // 与 .dynsym 已定义符号集合一致、无 forma_/__forma_ 前缀。
            checkLibsystemSymbols(
                path.join(ROOT, project.post_build.artifact),
                path.join(ROOT, project.post_build.symbol_manifest),
            );
        }
    }
}

// Rust stable does not expose ELF weak definitions as a source-level feature.
// Patch only the generated ELF dynsym binding after linking; the input is
// validated as ELF64 little-endian and no source or third-party artifact is
// modified.
function weakenElfDynamicSymbol(file, symbolName) {
    // clean：递归清理所有 target/ 与临时产物。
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
    } catch (e) { /* 忽略清理错误 */ }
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

// LTO can retain #[export_name] functions in .dynsym while marking them
// LOCAL/HIDDEN. Promote only explicitly declared Forma runtime ABI symbols.
function exportElfDynamicSymbols(file, symbolNames) {
    const mappings = symbolNames.map(entry =>
        typeof entry === 'string' ? { from: entry, to: entry } : entry);
    const names = new Set(mappings.map(entry => entry.from));
    const data = fs.readFileSync(file);
    if (data.length < 64 || data.readUInt32LE(0) !== 0x464c457f || data[4] !== 2 || data[5] !== 1) {
        throw new BuildError(`post-build artifact is not ELF64 little-endian: ${file}`);
    }

    const sectionOffset = Number(data.readBigUInt64LE(40));
    const sectionSize = data.readUInt16LE(58);
    const sectionCount = data.readUInt16LE(60);
    if (!sectionOffset || !sectionSize || !sectionCount ||
        sectionOffset + sectionSize * sectionCount > data.length) {
        throw new BuildError(`invalid ELF section table: ${file}`);
    }

    const found = new Set();
    for (let index = 0; index < sectionCount; index++) {
        const section = sectionOffset + index * sectionSize;
        if (data.readUInt32LE(section + 4) !== 11) continue; // SHT_DYNSYM

        const symbolsOffset = Number(data.readBigUInt64LE(section + 24));
        const symbolsSize = Number(data.readBigUInt64LE(section + 32));
        const stringSection = data.readUInt32LE(section + 40);
        const entrySize = Number(data.readBigUInt64LE(section + 56));
        const strings = sectionOffset + stringSection * sectionSize;
        if (entrySize !== 24 || symbolsOffset + symbolsSize > data.length ||
            strings + sectionSize > data.length) {
            throw new BuildError(`invalid ELF dynamic symbol table: ${file}`);
        }

        const stringsOffset = Number(data.readBigUInt64LE(strings + 24));
        const stringsSize = Number(data.readBigUInt64LE(strings + 32));
        if (stringsOffset + stringsSize > data.length) {
            throw new BuildError(`invalid ELF dynamic string table: ${file}`);
        }

        for (let offset = symbolsOffset; offset < symbolsOffset + symbolsSize; offset += entrySize) {
            const nameOffset = data.readUInt32LE(offset);
            if (nameOffset >= stringsSize) continue;
            const end = data.indexOf(0, stringsOffset + nameOffset);
            if (end < 0 || end >= stringsOffset + stringsSize) continue;
            const name = data.subarray(stringsOffset + nameOffset, end).toString('ascii');
            const mapping = mappings.find(entry => entry.from === name || entry.to === name);
            if (!mapping) continue;

            data[offset + 4] = (data[offset + 4] & 0x0f) | 0x10; // STB_GLOBAL
            data[offset + 5] &= 0xfc; // STV_DEFAULT
            if (mapping.to !== name) {
                const replacement = Buffer.from(`${mapping.to}\0`, 'ascii');
                const available = end - (stringsOffset + nameOffset) + 1;
                if (replacement.length > available) {
                    throw new BuildError(`dynamic symbol rename does not fit: ${name} -> ${mapping.to}`);
                }
                replacement.copy(data, stringsOffset + nameOffset);
                data.fill(0, stringsOffset + nameOffset + replacement.length, end + 1);
            }
            found.add(mapping.from);
        }
    }

    const missing = [...names].filter(name => !found.has(name));
    if (missing.length) {
        throw new BuildError(`dynamic symbols not found in ${file}: ${missing.join(', ')}`);
    }
    fs.writeFileSync(file, data);
}

// C++ 运行时（libc++.so）与 cxxhello 由独立脚本构建：不经过 cargo，
// 因为 libc++abi 是 C++ 源码 + 自有版本脚本，clang++/rust-lld 更直接。
function buildLibcxx() {
    if (!fs.existsSync(path.join(ROOT, 'third_party', 'llvm'))) {
        console.log('[skip] libc++: third_party/llvm missing (run node tools/fetch_libcxx.js)');
        return;
    }
    sh('node', ['tools/build_libcxx.js'], { cwd: ROOT });
}

// zsh：纯 C 的真实程序，用来验证 POSIX/信号/终端/作业控制层。
function buildZsh() {
    if (!fs.existsSync(path.join(ROOT, 'third_party', 'zsh'))) {
        console.log('[skip] zsh: third_party/zsh missing (run node tools/fetch_zsh.js)');
        return;
    }
    sh('node', ['tools/build_zsh.js'], { cwd: ROOT });
}

function packDisk({ skipUutils = false, includeTests = false, profile = null, guiOnly = false } = {}) {
    requireFile(KERNEL_BIN, 'kernel');
    if (!guiOnly) {
        buildLibcxx();
        buildZsh();
    }
    const staging = `${DISK}.tmp-${process.pid}`;
    removeFile(staging);
    const args = ['boot/image/mk_redoxfs_disk.js'];
    if (includeTests) args.push('--include-tests', 'yes');
    const missing = [];
    const imageEntries = includeTests
        ? [...PACKAGED_PROGRAMS, ...TEST_PROGRAMS]
        : PACKAGED_PROGRAMS;
    for (const entry of imageEntries) {
        const artifactDir = IMAGE_CONFIG.build?.targets?.[entry.buildTarget]?.artifact_dir;
        const output = artifactDir ? path.join(ROOT, artifactDir) : null;
        if (!output) throw new BuildError(`no artifact directory for ${entry.buildTarget}`);
        const bin = entry.buildTarget === 'uutils'
            ? findUutilsBinary()
            : entry.buildTarget === 'shadow'
                ? findShadowBinary()
                : entry.buildTarget === 'diskutils'
                    ? findDiskutilsBinary()
                    : (entry.sourcePath ? path.resolve(ROOT, entry.sourcePath) : path.join(output, entry.name));
        if (bin && fs.existsSync(bin)) args.push('--' + entry.name, path.relative(ROOT, bin));
        else if (!(skipUutils && entry.buildTarget === 'uutils')) {
            // GUI 快速档只编 GUI 那套：没编的 CLI 程序跳过（镜像里保留上一次全量
            // 构建的产物由 mk 脚本自己找，这里只告警）。
            if (guiOnly) console.warn(`[warn] GUI build: 跳过未构建的镜像程序 ${entry.name}`);
            else missing.push(`${entry.name} (${entry.buildTarget})`);
        }
    }
    for (const entry of IMAGE_CONFIG.libraries?.list || []) {
        const file = entry.source_path ? path.resolve(ROOT, entry.source_path) : null;
        if (!file || !fs.existsSync(file)) missing.push(`${entryName(entry)} (library)`);
    }
    for (const entry of IMAGE_CONFIG.kmods?.list || []) {
        const file = entry.source_path ? path.resolve(ROOT, entry.source_path) : null;
        if (!file || !fs.existsSync(file)) missing.push(`${entryName(entry)} (kmod)`);
    }
    if (missing.length) throw new BuildError(`required image artifacts are missing:\n  ${missing.join('\n  ')}`);
    args.push('-o', path.relative(ROOT, staging));
    try {
        sh('node', args, { cwd: ROOT });
        requireFile(staging, 'staged disk image');
        try {
            fs.renameSync(staging, DISK);
        } catch (renameError) {
            // Windows/NTFS 大小写不敏感且符号链接有限，需特殊处理路径。
            // 路径统一用正斜杠，避免 MinGW 与 Node 的分隔符差异。
            fs.copyFileSync(staging, DISK);
            removeFile(staging);
        }
        markImageBuilt(profile || imageProfile({ includeTests, skipUutils }));
    } catch (error) {
        removeFile(staging);
        throw error;
    }
}

function doDynamicBuild(userPackages = null, { skipUutils = false, includeTests = false } = {}) {
    const profile = imageProfile({
        filters: userPackages || [],
        includeTests,
        skipUutils,
    });
    if (canReuseImage(profile)) {
        console.log(`[REUSE] image inputs unchanged (${profile})`);
        return;
    }
    imageInputSnapshot = newestImageInput(includeTests);
    preflight();
    ensureThirdPartySources();
    buildKernel();
    buildKmods();
    buildBootloader();
    if (userPackages) buildUserspacePackages(userPackages, { skipUutils });
    else buildUserspace({ skipUutils });
    packDisk({ skipUutils, includeTests, profile });
}

function doFocusedBuild(filters, { skipUutils = false, includeTests = true, profile: forcedProfile = null } = {}) {
    const profile = forcedProfile || imageProfile({ filters, includeTests, skipUutils });
    if (canReuseImage(profile)) {
        console.log(`[REUSE] image inputs unchanged (${profile})`);
        return true;
    }
    // packDisk() creates one coherent system image rather than a per-test
    // subset. A clean tree therefore needs every non-uutils image program,
    // even when the caller selected only one regression. Keep the selected
    // packages too so test manifests remain the source of test dependencies.
    const packages = [
        ...(TEST_MANIFEST.common_packages || []),
        ...PACKAGED_PROGRAMS
            .filter(entry => entry.buildTarget !== 'uutils' &&
                !NON_CARGO_PROGRAMS.has(entry.name))
            .map(entry => entry.name),
        ...TEST_PROGRAMS.map(entry => entry.name).filter(name => !NON_CARGO_PROGRAMS.has(name)),
    ];
    let hasDynamic = false;
    for (const name of filters) {
        if (!(name in TEST_MANIFEST.packages)) return false;
        if ((TEST_MANIFEST.dynamic_tests || []).includes(name)) hasDynamic = true;
        packages.push(
            ...(TEST_MANIFEST.packages[name] || []).filter(p => !NON_CARGO_PROGRAMS.has(p)),
        );
    }
    // Dynamic regressions exercise the loader and need no coreutils. Keeping
    // uutils out of this path also prevents unrelated host-libc link failures
    // from masking a dynamic-loader result.
    if (hasDynamic) doDynamicBuild(packages, { skipUutils: true, includeTests });
    else {
        imageInputSnapshot = newestImageInput(includeTests);
        preflight();
        ensureThirdPartySources();
        buildKernel();
        buildKmods();
        buildBootloader();
        buildUserspacePackages(packages, { skipUutils });
        packDisk({ skipUutils, includeTests, profile });
    }
    return true;
}

// ---------------------------------------------------------------------------
// GUI-only 快速构建（node build.js build-gui）
// ---------------------------------------------------------------------------
// 图形栈迭代期只关心 GUI：内核 + kmod + 引导 + 启动链服务 + 四个 GUI app +
// 它们用到的 tools/libs。uutils / shadow / diskutils / fpm / sudo-rs / 用户驱动
// / zsh / libc++ / tests/* 全部跳过（这些产物上一次全量构建已经在镜像里，
// 不再每轮重编）。镜像缺的非必需程序只告警，不报错。
const GUI_PACKAGES = [
    // services：GUI 启动链
    'init', 'sysmgr', 'devmgr', 'fpmd', 'compd', 'greetd', 'dockd', 'sessiond', 'tty', 'console', 'login',
    // apps
    'workbench', 'terminal', 'gallery', 'files',
    // workbench 的启动目标 + shell
    'sh', 'editor', 'config', 'ps', 'sleep', 'forma-target',
    // 应用依赖的库
    'libdevmgr', 'libioq', 'libconfig', 'textkit', 'libservice', 'libwire', 'libvk', 'scene',
    'font8x16', 'libconsole',
];

function doGuiBuild() {
    const profile = `gui${IMAGE_VARIANT ? ':' + IMAGE_VARIANT : ''}`;
    if (canReuseImage(profile)) {
        console.log(`[REUSE] image inputs unchanged (${profile})`);
        return;
    }
    imageInputSnapshot = newestImageInput(false);
    preflight();
    ensureThirdPartySources();
    buildKernel();
    buildKmods();
    buildBootloader();
    buildUserspacePackages(GUI_PACKAGES, { skipUutils: true, guiOnly: true });
    buildGuiAppsDynamic();
    packDisk({ skipUutils: true, includeTests: false, profile, guiOnly: true });
}

// AppKit 形态（参照 Cocoa.framework）：GUI app 不自带 UI 引擎，改以
// `-C prefer-dynamic` 链接 /System/lib 里的共享库（libobjectui_core.so /
// libobjectui_forma.so / libsystem.so），本体只剩自己的代码。实测 files 从
// 28.6 MB 降到 0.72 MB，DT_NEEDED 只有这三项。
//
// 必须与其余程序分开构建：prefer-dynamic 会把 std/libc 也变成 dylib，而
// init/compd/sessiond 要在 /System/lib 挂载、dynlinker 就绪之前跑起来，不
// 能依赖这些共享库。灰度期先只转 files（它同时还能从终端手工启动验证）。
// `greetd` 也是 UI 消费者（登录页是 ObjectUI 画的），和 workbench 同一档。
const GUI_DYNAMIC_APP_PACKAGES = ['workbench', 'terminal', 'gallery', 'files', 'greetd'];
function buildGuiAppsDynamic() {
    const apps = process.env.FORMA_DYNAMIC_GUI_APPS
        ? process.env.FORMA_DYNAMIC_GUI_APPS.split(',').map(s => s.trim()).filter(Boolean)
        : GUI_DYNAMIC_APP_PACKAGES;
    if (apps.length === 0) return;
    FORMA_STD_TOOLCHAIN ||= prepareToolchain();
    console.log(`==> [2.5/3] Build GUI apps as shared-framework consumers: ${apps.join(', ')}...`);
    const args = ['build', '--release', ...DYNAMIC_BUILD_STD_ARGS, '--config', formaLinkerCargoConfig()];
    for (const name of apps) args.push('-p', name);
    const env = dynamicEnv({ RUSTUP_TOOLCHAIN });
    env.RUSTFLAGS = `${env.RUSTFLAGS} -C prefer-dynamic`;
    sh('cargo', args, { cwd: USER_DIR, env });
    stripFrameworkDylibs();
}

/// 框架库收尾：剥掉 `.symtab` / `.strtab`（libobjectui_core.so 里这两段合计
/// 约 6 MB，其中 `.strtab` 5.1 MB 全是符号名）。它们不进 PT_LOAD，装载时本来
/// 也读不到，但会让文件、打包镜像和首次逐页取帧的页数一起变大。dynlinker
/// 只用 `.dynsym`，剥掉不影响动态链接与回溯（回溯退化为地址）。
function stripFrameworkDylibs() {
    const release = path.join(USER_DIR, 'target', 'x86_64-forma', 'release');
    const strip = 'C:/msys64/usr/bin/strip.exe';
    if (!fs.existsSync(strip)) {
        console.warn(`[warn] strip 缺失，跳过符号表剥离: ${strip}`);
        return;
    }
    for (const name of ['libobjectui_core.so', 'libobjectui_forma.so']) {
        const file = path.join(release, name);
        if (!fs.existsSync(file)) {
            console.warn(`[warn] 未找到 ${name}，跳过符号表剥离`);
            continue;
        }
        const before = fs.statSync(file).size;
        // 刚链接完的 .so 尺寸 18 MB，Defender/索引器/剪映 MCP 的文件监视
        // 会在写完后立刻打开它扫一遍，此时 strip 的"先复制到临时名再改名"
        // 会拿到 EBUSY（msys 报 "Device or resource busy"）。这不是构建错误，
        // 只是抢锁失败：退避重试几次，实在拿不到就保留符号表继续——
        // 剥符号只影响镜像体积，不影响正确性。
        let ok = false;
        for (let attempt = 0; attempt < 6 && !ok; attempt++) {
            if (attempt > 0) sleepMs(400 * attempt);
            const r = cp.spawnSync(strip, ['--strip-unneeded', file], { stdio: 'inherit', cwd: ROOT });
            ok = r.status === 0;
        }
        if (!ok) {
            console.warn(`[warn] ${name}: 文件被占用，跳过符号表剥离（不影响功能，仅体积变大）`);
            continue;
        }
        const after = fs.statSync(file).size;
        console.log(`   ${name}: ${(before / 1e6).toFixed(1)} MB -> ${(after / 1e6).toFixed(1)} MB`);
    }
}

/** 同步休眠（build.js 主体是同步流程，没有事件循环可等）。 */
function sleepMs(ms) {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function filterTestsForUutils(filters) {    const requested = filters.length === 0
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
    checkArch();
    const requested = process.argv.slice(3)
        .map(n => TEST_MANIFEST.aliases?.[n] || n);
    const filters = skipUutils ? filterTestsForUutils(requested) : requested;
    const focused = filters.length > 0 && !filters.some(isDynamicTest);
    const profile = focused
        ? staticFocusedProfile(skipUutils)
        : imageProfile({ filters, includeTests: true, skipUutils });
    if (canReuseImage(profile)) {
        console.log(`[REUSE] disk.img unchanged (${profile}); skipping build`);
    } else if (filters.length === 0) {
        doDynamicBuild(null, { skipUutils, includeTests: true });
    } else if (!doFocusedBuild(filters, { skipUutils, includeTests: true, profile: focused ? profile : null })) {
        console.warn('   Unknown test filter; falling back to a full build');
        doDynamicBuild(null, { skipUutils, includeTests: true });
    }
    console.log('\n==> Running boot regression tests...');
    sh('node', ['boot/test/run_tests.js', ...filters], { cwd: ROOT });
}

function doBuild() {
    doVerify();
    // Dynamic linking is part of the base system image. Keep manual runs
    // aligned with test images so runtime-loaded libraries are always packed.
    doDynamicBuild();
    console.log('\n==> 打包 disk.img: ' + DISK);
}

function doBuildNoUutils() {
    doVerify();
    doDynamicBuild(null, { skipUutils: true });
    console.log('\n==> 打包 disk.img（跳过 uutils）: ' + DISK);
}

function doBuildFpm() {
    buildFpm();
    console.log(`\n==> fpm 构建完成: ${FPM_COMMANDS.join(', ')}`);
    console.log(`    产物目录: ${path.join(ROOT, FPM_BUILD.artifact_dir)}`);
}

function doRun() {
    doBuild();
    console.log('\n==> 启动 QEMU (GTK, keyboard grab on hover)...');
    sh(QEMU, [
        '-machine', 'q35',
        // IOMMU：与 boot/test/testlib.js 保持一致；用户态驱动 DMA 域前置。
        '-device', 'intel-iommu,intremap=off,eim=off',
        '-global', 'intel-iommu.caching-mode=on',
        // 加速器/CPU:TCG。4 vCPU(MTTCG)把 login 墙钟从 ~77s 降到 ~25s;
        // 曾暴露内核堆 expansion 物理前缀错位(init 写目录项 #PF),
        // 已修 + 启动自检。FORMA_QEMU_SMP=1 可回到单核最小并发。
        // WHPX 与本仓库 OVMF(DEBUG 构建)在 PlatformPei 阶段 #GP,不可用。
        '-accel', 'tcg,thread=multi,tb-size=256',
        '-cpu', 'max',
        '-smp', String(process.env.FORMA_QEMU_SMP || 4),
        '-drive', `if=pflash,format=raw,readonly=on,file=${OVMF}`,
        '-device', 'ich9-ahci,id=ahci',
        '-drive', `id=root,file=${DISK},format=raw,if=none,cache=writethrough`,
        '-device', 'ide-hd,drive=root,bus=ahci.0',
        // ESP 挂 AHCI.1(2026-10-09 排障):QEMU11 下 usb-storage 枚举慢于
        // OVMF BDS 扫描,固件看不到 ESP 就落进 UEFI Shell;AHCI 同步枚举,
        // OVMF 能自动引导 \EFI\BOOT\BOOTX64.EFI。fat 用 rw:QEMU11 要求
        // fat:ro 显式 readonly=on,且与 testlib.js 测试环境保持一致。
        '-drive', `id=esp,file=fat:rw:${ESP_QEMU},format=raw,if=none`,
        '-device', 'ide-hd,drive=esp,bus=ahci.1',
        // usb-kbd/usb-tablet:与 testlib.js 测试环境一致的内核输入路径。
        '-device', 'qemu-xhci,id=xhci',
        '-device', 'usb-kbd,bus=xhci.0',
        '-device', 'usb-tablet,bus=xhci.0',
        // 字体栈内存预算(2026-10-09 cjkout 挂死根因):fontdue 全量解析
        // 16MB NotoSansMonoCJKsc 峰值 ~333MB(宿主实测),256M guest 必然
        // kernel OOM→panic(且 panic 自身要分配,输出截断后三重错误)。
        // 1G 预算:字体 333MB + 内核/服务 ~100MB,留足余量。
        '-m', '1G',
        '-display', 'gtk,grab-on-hover=on',
        '-k', 'en-us',
    ],
       { cwd: ROOT });
}

function rmrf(p) {
    if (!fs.existsSync(p)) return;
    fs.rmSync(p, { recursive: true, force: true });
    console.log('   清理: ' + (path.relative(ROOT, p) || '.'));
}

function removeFileIfPresent(file) {
    if (!fs.existsSync(file)) return;
    fs.rmSync(file, { force: true });
    console.log('   清理: ' + path.relative(ROOT, file));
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

// ABI 门禁：syscall 编号唯一性、abi 之外禁止第二数字表/#[path] 包含/asm 硬编号。
// 离线运行（node build.js verify），不依赖 QEMU。
function doVerify() {
    const problems = [];
    const abiDir = path.join(ROOT, 'shared', 'abi', 'src');
    const abiFiles = [];
    (function walk(dir) {
        for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
            const full = path.join(dir, entry.name);
            if (entry.isDirectory()) walk(full);
            else if (entry.name.endsWith('.rs')) abiFiles.push(full);
        }
    })(abiDir);

    // 1. syscall 编号唯一性
    const numbers = new Map();
    for (const file of abiFiles) {
        const text = fs.readFileSync(file, 'utf-8');
        for (const m of text.matchAll(/pub const (SYS_\w+): u32 = (\d+);/g)) {
            const [, name, value] = m;
            if (numbers.has(value)) {
                problems.push(`duplicate syscall number ${value}: ${numbers.get(value)} vs ${name} (${file})`);
            }
            numbers.set(value, name);
        }
    }
    if (numbers.size === 0) problems.push('no SYS_ constants found under abi/src');

    // 2. abi 之外禁止：第二 SYS_ 数字表 / #[path] 包含 abi / asm 硬编号
    const scanRoots = [path.join(ROOT, 'kernel', 'src'), path.join(ROOT, 'userspace'), path.join(ROOT, 'drivers')];
    for (const rootDir of scanRoots) {
        (function walk(dir) {
            if (dir.includes(`${path.sep}target${path.sep}`) || /\\target$/.test(dir) || dir.endsWith(`${path.sep}abi`)) return;
            for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
                if (entry.name === '.git' || entry.name === 'node_modules') continue;
                const full = path.join(dir, entry.name);
                if (entry.isDirectory()) { walk(full); continue; }
                if (!entry.name.endsWith('.rs')) continue;
                const text = fs.readFileSync(full, 'utf-8');
                const rel = path.relative(ROOT, full);
                for (const line of text.split('\n')) {
                    if (/pub const SYS_\w+: u32 = \d+/.test(line)) {
                        problems.push(`second syscall number table: ${rel}: ${line.trim()}`);
                    }
                    if (/#[\[]path\s*=\s*"[^"]*abi\//.test(line)) {
                        // 例外：libc 是 build-std 依赖图的成员，cargo 对该图中
                        // 经 patch 引入的依赖节点不注入 core 依赖边（abi
                        // 会 E0463），因此 libc 保留 #[path] 文件包含。
                        if (rel.startsWith('userspace' + path.sep + 'libs' + path.sep + 'libc')) continue;
                        problems.push(`#[path] include of abi (use the abi crate): ${rel}: ${line.trim()}`);
                    }
                    if (/"rax"\)\s+\d+u64/.test(line) || /syscall\w*\(\s*\d+\s*[,)]/.test(line)) {
                        problems.push(`raw numeric syscall: ${rel}: ${line.trim()}`);
                    }
                    // 4. 用户约束:常规程序禁止裸 syscall(asm 中直接发起
                    // 系统调用)。只有 libSystem/libc/动态装载这几层允许。
                    if (rel.startsWith('userspace' + path.sep)
                        && !rel.startsWith('userspace' + path.sep + 'libs' + path.sep + 'libsystem')
                        && !rel.startsWith('userspace' + path.sep + 'libs' + path.sep + 'libc')
                        && !rel.startsWith('userspace' + path.sep + 'libs' + path.sep + 'dynlib')
                        && !rel.startsWith('userspace' + path.sep + 'libs' + path.sep + 'dynlinker')
                        && line.includes('"syscall"')) {
                        problems.push(`raw syscall in program (use libSystem/libc wrappers): ${rel}: ${line.trim()}`);
                    }
                }
            }
        })(rootDir);
    }

    if (problems.length > 0) {
        for (const p of problems) console.error(`[verify] FAIL: ${p}`);
        throw new BuildError(`verify failed: ${problems.length} problem(s)`);
    }
    console.log(`==> [verify] OK: ${numbers.size} syscall numbers unique, no stray tables/#[path]/raw numerics`);
}

function doClean() {
    console.log('==> 清理构建产物...');

    // Cargo may create independent target directories for the kernel,
    // bootloader, userspace crates, uutils and the bundled filesystem tool.
    // Discover them instead of maintaining a list that will silently age.
    removeTargetDirectories(ROOT);
    const freshPrefix = path.join(USER_DIR, 'target-std-fresh');
    if (fs.existsSync(path.dirname(freshPrefix))) {
        for (const name of fs.readdirSync(path.dirname(freshPrefix))) {
            if (name.startsWith(path.basename(freshPrefix))) rmrf(path.join(path.dirname(freshPrefix), name));
        }
    }

    // These are build/test outputs. Source assets such as font_8x16.bin and
    // checked-in boot scripts are intentionally outside this list.
    for (const file of [
        DISK,
        path.join(UEFI_DIR, 'qemu.log'),
    ]) removeFileIfPresent(file);
    rmrf(path.join(UEFI_DIR, 'esp'));

    const bootDirs = [path.join(ROOT, 'boot', 'image'), path.join(ROOT, 'boot', 'test')];
    for (const bootDir of bootDirs) {
        if (!fs.existsSync(bootDir)) continue;
        for (const name of fs.readdirSync(bootDir)) {
            if (name.startsWith('.redoxfs-image-')) rmrf(path.join(bootDir, name));
            if (/^_serial_.*\.log$/.test(name) || /^_iret_.*\.log$/.test(name)) {
                removeFileIfPresent(path.join(bootDir, name));
            }
            if (/^_pm_.*\.bin$/.test(name)) removeFileIfPresent(path.join(bootDir, name));
        }
    }
    console.log('==> 清理 boot 临时镜像...');
}

// ---------------------------------------------------------------------------
// 环境自检（doctor）与第三方源码准备
//
// 目标：换一台机器，clone 下来 + 装好编译环境，就能直接 build。
// 所有"只有本机才有"的东西必须在这里被查出来，并给出可以直接执行的安装
// 命令，而不是等到链接阶段抛一个看不懂的 error。
// ---------------------------------------------------------------------------
const HARD = 'hard';
const SOFT = 'soft';

function whichSync(name) {
    const suffixes = process.platform === 'win32' ? ['.exe', '.cmd', '.bat', ''] : [''];
    for (const dir of (process.env.PATH || '').split(path.delimiter)) {
        if (!dir) continue;
        for (const suffix of suffixes) {
            const candidate = path.join(dir, name + suffix);
            try {
                if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate;
            } catch { /* 忽略不可读目录 */ }
        }
    }
    return null;
}

function rustSysrootDir() {
    const result = cp.spawnSync(process.env.FORMA_RUSTC || 'rustc', ['--print', 'sysroot'], { encoding: 'utf8' });
    return result.status === 0 && result.stdout.trim() ? result.stdout.trim() : null;
}

function rustupOk() {
    const result = cp.spawnSync('rustup', ['run', RUSTUP_TOOLCHAIN, 'rustc', '-V'], { encoding: 'utf8' });
    return result.status === 0;
}

function doctorChecks() {
    const checks = [];
    const add = (level, label, ok, hint, detail) => checks.push({ level, label, ok, hint: hint || '', detail: detail || '' });

    const nodeMajor = Number(process.versions.node.split('.')[0]);
    add(HARD, `Node.js (>=18)`, nodeMajor >= 18, 'https://nodejs.org/ (LTS)', `当前 ${process.versions.node}`);
    add(HARD, `rustup 工具链 ${RUSTUP_TOOLCHAIN}`, rustupOk(),
        `rustup toolchain install ${RUSTUP_TOOLCHAIN}`, `宿主 ${HOST_TRIPLE}`);

    const sysroot = rustSysrootDir();
    const rustSrc = sysroot && path.join(sysroot, 'lib', 'rustlib', 'src', 'rust', 'library');
    add(HARD, 'rust-src 组件', Boolean(rustSrc && fs.existsSync(rustSrc)),
        `rustup component add rust-src --toolchain ${RUSTUP_TOOLCHAIN}`, sysroot || 'rustc 不可用');
    // 共享工具链的 rust-src 必须保持上游原样：历史上有人把 forma 的 libc fork
    // 以绝对路径 patch 进 library/Cargo.toml，结果每台机器的 build-std 都会
    // 多解析出一个指向别人仓库路径的 libc，报 lockfile collision。
    if (rustSrc) {
        const manifest = path.join(rustSrc, 'Cargo.toml');
        const polluted = fs.existsSync(manifest)
            && /^\s*libc\s*=\s*\{\s*path\s*=\s*["'][A-Za-z]:/m.test(fs.readFileSync(manifest, 'utf8'));
        add(HARD, 'rust-src 未被机器路径污染', !polluted,
            `rustup component remove rust-src --toolchain ${RUSTUP_TOOLCHAIN} && `
            + `rustup component add rust-src --toolchain ${RUSTUP_TOOLCHAIN}`,
            polluted ? `${manifest} 含绝对路径 libc patch` : 'library/Cargo.toml 保持上游');
    }
    const hostLibDir = sysroot && path.join(sysroot, 'lib', 'rustlib', HOST_TRIPLE, 'bin');
    const rustLld = hostLibDir && ['rust-lld.exe', 'rust-lld']
        .map(n => path.join(hostLibDir, n)).find(p => fs.existsSync(p));
    add(HARD, 'llvm-tools（rust-lld）', Boolean(rustLld),
        `rustup component add llvm-tools --toolchain ${RUSTUP_TOOLCHAIN}`, hostLibDir || '');

    add(HARD, 'Forma 链接器包装', fs.existsSync(FORMA_LINKER),
        '仓库文件缺失：userspace/.cargo/forma-lld-wrapper(.exe) 未随仓库带下来', FORMA_LINKER);

    const gcc = whichSync(process.platform === 'win32' ? 'gcc' : 'cc');
    add(HARD, process.platform === 'win32' ? 'MinGW gcc.exe' : 'C 编译器', Boolean(gcc),
        process.platform === 'win32'
            ? 'winget install MSYS2.MSYS2 后 pacman -S mingw-w64-x86_64-gcc（或把 MinGW bin 加进 PATH）'
            : 'apt install build-essential / xcode-select --install',
        gcc || 'PATH 中未找到');

    add(HARD, 'git', Boolean(whichSync('git')), 'https://git-scm.com/downloads', whichSync('git') || '');
    add(SOFT, 'curl', Boolean(whichSync('curl')),
        'Windows 10+ 自带；Linux: apt install curl（shadow / sudo-rs 源码下载用）', '');
    add(SOFT, 'tar', Boolean(whichSync('tar')), 'Windows 10+ 自带 bsdtar；Linux: 自带', '');

    const qemu = whichSync(QEMU);
    add(SOFT, 'QEMU (qemu-system-x86_64)', Boolean(qemu),
        'winget install SoftwareFreedomConservancy.QEMU（只有 run/test 需要，build 不需要）', qemu || 'PATH 中未找到');
    add(SOFT, 'nasm', Boolean(whichSync('nasm')), 'https://www.nasm.us/ 或 pacman -S nasm', '');
    add(HARD, 'OVMF 固件', fs.existsSync(OVMF), 'third_party/ovmf 未入库完整：重新 clone 或在该目录放置 OVMF.fd', OVMF);

    for (const [dir, script, what] of THIRD_PARTY_FETCH) {
        const present = fs.existsSync(path.join(ROOT, 'third_party', dir));
        add(SOFT, `第三方源码 ${dir}（${what}）`, present,
            `node build.js deps  （或 node ${script}）`, present ? '' : '首次构建会自动拉取');
    }
    return checks;
}

function doDoctor() {
    const checks = doctorChecks();
    const failedHard = checks.filter(c => !c.ok && c.level === HARD);
    const failedSoft = checks.filter(c => !c.ok && c.level === SOFT);
    console.log(`==> 环境自检 (宿主 ${HOST_TRIPLE}, 工具链 ${RUSTUP_TOOLCHAIN}, Node ${process.versions.node})\n`);
    for (const c of checks) {
        const mark = c.ok ? ' OK ' : (c.level === HARD ? 'FAIL' : 'WARN');
        console.log(`[${mark}] ${c.label}${c.detail ? '  — ' + c.detail : ''}`);
        if (!c.ok && c.hint) console.log(`        ↳ ${c.hint}`);
    }
    console.log('');
    if (failedHard.length === 0) {
        console.log(`[doctor] 编译环境就绪${failedSoft.length ? `（${failedSoft.length} 项可选缺失，run/test 可能受影响）` : ''}`);
        return true;
    }
    console.log(`[doctor] ${failedHard.length} 项必需依赖缺失，按上面的 ↳ 提示安装后重跑 node build.js doctor`);
    return false;
}

// 第三方源码（不入库，首次构建按需拉取）。fetch 脚本自带 sha256 校验与
// MANIFEST，拉完可离线复用。
const THIRD_PARTY_FETCH = [
    ['zsh', 'tools/fetch_zsh.js', 'zsh / chello'],
    ['llvm', 'tools/fetch_libcxx.js', 'libc++'],
    ['uca', 'tools/fetch_uca.js', 'Unicode 排序表'],
    ['freebsd', 'tools/fetch_freebsd_libc.js', 'FreeBSD libc 子集'],
];

function ensureThirdPartySources() {
    // FORMA_NO_FETCH=1：完全离线，缺什么只警告不联网（随后由缺少产物报错兜底）。
    if (process.env.FORMA_NO_FETCH === '1') {
        for (const [dir] of THIRD_PARTY_FETCH) {
            if (!fs.existsSync(path.join(ROOT, 'third_party', dir))) {
                console.warn(`[warn] third_party/${dir} 缺失，且 FORMA_NO_FETCH=1：镜像会缺对应产物`);
            }
        }
        return;
    }
    for (const [dir, script, what] of THIRD_PARTY_FETCH) {
        if (fs.existsSync(path.join(ROOT, 'third_party', dir))) continue;
        console.log(`==> 拉取第三方源码 ${dir}（${what}）...`);
        sh('node', [script], { cwd: ROOT });
    }
}

// 构建前的硬性环境检查：缺必需依赖时给可执行的修复提示，而不是让 cargo 报
// "linker not found / cannot find crate core" 这种看不懂的错。
function preflight() {
    const missing = doctorChecks().filter(c => !c.ok && c.level === HARD);
    if (missing.length === 0) return;
    throw new BuildError(
        '编译环境不完整：\n'
        + missing.map(c => `  - ${c.label}${c.detail ? ` (${c.detail})` : ''}\n      ↳ ${c.hint}`).join('\n')
        + '\n  运行 node build.js doctor 查看全部检查项',
    );
}

process.on('uncaughtException', error => {
    console.error(`\n[build.js] ${error.message}`);
    process.exitCode = 1;
});

const cmd = process.argv[2] || 'build';
if (cmd === 'doctor') {
    process.exitCode = doDoctor() ? 0 : 1;
} else if (cmd === 'deps') {
    ensureThirdPartySources();
    console.log('[deps] 第三方源码就绪');
} else {
ensurePackageKey();
switch (cmd) {
    case 'check': doCheck(); break;
    case 'arch': checkArch(); break;
    case 'build': doBuild(); break;
    case 'build-gui': doGuiBuild(); break;
    case 'run':   doRun();   break;
    case 'test':  doTestFast();  break;
    case 'test-no-uutils': doTestFast({ skipUutils: true }); break;
    case 'build-no-uutils': doBuildNoUutils(); break;
    case 'dynamic-test': doDynamicBuild(null, { skipUutils: true }); break;
    case 'fpm': doBuildFpm(); break;
    case 'pack-no-uutils': packDisk({ skipUutils: true }); break;
    case 'clean': doClean(); break;
    case 'verify': doVerify(); break;
    default:
        console.log('用法: node build.js [doctor|deps|check|build|build-gui|build-no-uutils|run|test|test-no-uutils|dynamic-test|fpm|pack-no-uutils|clean|verify]');
        process.exit(1);
}
}
