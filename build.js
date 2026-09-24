#!/usr/bin/env node
// build.js �?FormaOS 濠电偞鍨堕幐鎾磻閹剧粯鈷戞繛鍡樺劤閺嬬喖鏌ｆ惔顔肩仩妞?闂佸搫顦弲婊堝礉濮椻偓閵嗕線骞嬮敂钘夋畻濠殿喗锕╅崢浠嬪箯?
//
// 闂備焦妞垮鍧楀礉瀹ュ洦鍏滈柛顐ｆ礃閺?
//   node build.js            缂傚倷鐒︾粙鎴λ囬鐐茬畺?build闂備焦瀵х粙鎴︽偋韫囨洘顫曟い蹇撴鐎氭岸鏌熺€涙绠撶€殿喖娼″娲敊閸濆嫬顬堥梺鑹板吹閸犳牠鐛澶婄闁告劘灏欏Ο?disk.img�?
//   node build.js build      LibOS/Userspace/Kernel 缂傚倸鍊搁崐褰掓偋閻愮儤�?+ 闂備胶鎳撻悘姘跺箰閸濄儮�?disk.img
//   node build.js run        build 闂備礁鎲￠懝鐐殽閹间礁绠氶幖娣妼缁�?QEMU闂備焦瀵х粙鎴濓耿閻ゅ硛 缂傚倷鐒﹂崝鏍€冮崨鑸汗婵炴垯鍨洪弲?
//   node build.js test       build 闂備礁鎲￠懝鍓р偓娑掓櫅铻為柕鍫濇缁剁偟鐥幆褜鍎戦柣?boot/run_tests.js 闂備胶顭堢换鍫ュ礉瀹€鍕┾偓鍐煥閸曨収娴勯柣鐘烘閸庛倗绮堥埀顒勬�?
//   node build.js test hello boot   闂備礁鎲￠悷顖涚閿濆洨鐜婚柛銉墮缁犱即鏌涢妷鎴濇噺濮ｅ酣姊哄ú缁樺▏闁告柨顑囧�?
//   node build.js test-no-uutils stdhello  闂佽崵濮撮幖顐︽偪閸モ晜�?uutils 闂備礁鎼鍛偓姘煎墰缁辨捇骞樼拠鑼缎曢柟鍏肩暘閸婃鎮伴幘缁樼厵缂佸瀵ч幖鎰版煟閿濆鐣洪柟顔荤矙婵℃悂濡堕崶锔剧�?
//   node build.js build-no-uutils  闂佽崵濮撮幖顐︽偪閸モ晜�?uutils 闂備礁鎼鍛偓姘煎墰缁辨捇骞橀懡銈呯ウ闂佸吋鎮傚褔鍩呴悽鍛婄�?disk.img
//   node build.js clean      闂備礁鎲＄敮鐐寸箾閳ь剚绻涢崨顓㈠弰鐎规洘顨婃俊鎼佸煛娴ｇ袚闂備礁鎲￠悷顖炲垂閸洖闂紒瀣儥閸ゅ牓寮堕悙鏉垮祮闁绘稒鎹囬弻锝咁渻缂佹ɑ婢撻梺閫炲苯鍘搁柤鍐茬埣钘熼柛鈩冪⊕閸庡孩鎱ㄥ璇蹭壕闂佸搫妫楅幊妯虹暦閹惧湱鐤€閹艰揪绲块幉鍨攽閻愬瓨缍戞い鎴濈墦閹線顢涘☉姘ｆ灃闁诲孩绋掕摫妞は佸洦鐓涢柛灞剧閻�?
//
// 闂備胶绮划鐘诲垂娴兼番鈧倿濡搁埡鍌涙珫濠殿喗锕╅崢浠嬪箯闁秵鐓?bash 闂備礁鎼€氱兘宕归柆宥嗗€垫い鎺戝€绘稉宥夋煃?MSYS2闂備焦瀵х粙鎴︽偋婵犲伣?make/ls/rm闂備焦瀵х粙鎴βㄩ埀顒傜磼鏉堛劎绠炵€殿噮鍋婂畷銊╊敍濞戞瑦�?Node 缂傚倸鍊烽懗鍫曞窗瀹ュ洨鍗氶悗闈涙憸绾句粙鏌″鍐ㄥ缂佹鎹囬�?
// 闁诲氦顫夐幃鍫曞磿闁秴鐭楅柛褎顨嗛悡锝夋煕閹炬瀚�?rust-toolchain.toml 闂備礁婀遍…鍫澝洪妶澶嬪仼濡わ絽鍟弲顒勬煕瑜忓▓鐎塨le闂備焦瀵х粙鎴βㄩ埀顒傜磼鏉堛劎绠炵€规洘锕㈠畷銊╊敊閹屾闂備胶鍎甸弲鈺呭窗濡ゅ懏鍋?x86_64-unknown-none.json�?
// 闂備焦妞垮鍧楀礉瀹ュ鏄ユ繛鎴欏灩缁犳垵霉閿濆洤鍔嬬紒鎰殜閺屸€愁吋閸涱喖绐涢�?image_config.json �?forma_std target 濠电姰鍨瑰﹢杈ㄦ櫠濡も偓鍗遍柟杈剧畱�?

'use strict';
const cp   = require('child_process');
const fs   = require('fs');
const path = require('path');
const prepareToolchain = require('./tools/prepare_toolchain.js');

// 闂備焦妞垮鍧楀礉瀹ュ鏄ユ繛鎴欏灩缁?std 缂傚倷绀侀鍛搭敄閸涱垵濮虫い鎾跺Х绾惧ジ鏌ｉ弬鍨暢妞ゅ繐宕湁闁挎繂鐗婄涵鍫曟煛?nightly 闁诲氦顫夐幃鍫曞磿闁秴鐭楅柛褎顨嗛悡锝夋煙閹勫櫧缂佹劖顨婇�?rust-src �?std/Cargo.toml 濠电偞鎸荤喊宥囨崲閸℃瑧�?
// 闂傚倷绀侀妵妯肩矆娓氣偓閹偓銈ｉ崘銊ョ彉濡炪倖宸婚崑鎾寸節�?fork libc 0.2.189闂備焦瀵х粙鎴濐焽瀵ょ殙go build-std 濠电偞鍨堕幐鍝ョ矓鐎垫瓕濮抽柡灞诲劜�?[patch]闂備焦瀵х粙鎴﹀嫉椤掆偓閿曘垺瀵奸弶鎴炲祶?libc 闂備礁鎲￠悷顖涚閿濆绀?
// �?std 濠电偞鎸荤喊宥囨崲閸℃瑧鐭夐柛鈩冾焽閻濆爼鏌ｅΔ鈧悧濠囷綖閺嶃劎绠惧璺虹墕婵″ジ鏌涘▎蹇旑棦闁轰礁绉靛鍕醇濮橆兛澹曢梺绋跨灱閸嬫稓鏁畷鍥╃＝闁告劖鍎冲▍宥嗙箾婢舵盯妾紒瀣樀椤㈡﹢鍩ラ崱妯肩С .cargo/config.toml闂備焦瀵х粙鎺旂矙閹烘鏁嗘繝闈涙搐缁剁偤鏌涢弴銊ょ敖闁活厼鏈换娑欏緞閸繂顬堥梺鍛婄懃濡顢欒箛娑樜ㄩ柕澶堝劚缁额噣姊绘担鍝勪壕鐎规洘锕㈤幆宀勫箚瑜滈崵妤呮煕閺囨鏉归柛?
const NIGHTLY_TOOLCHAIN = process.env.FORMA_NIGHTLY_TOOLCHAIN ||
    'nightly-x86_64-pc-windows-gnu';
const NIGHTLY_RUSTUP_BIN = path.join(
    process.env.USERPROFILE || '', '.rustup', 'toolchains', NIGHTLY_TOOLCHAIN, 'bin',
);
process.env.FORMA_CARGO ||= process.env.FORMA_CARGO ||
    path.join(NIGHTLY_RUSTUP_BIN, 'cargo.exe');
process.env.FORMA_RUSTC ||= process.env.FORMA_RUSTC ||
    path.join(NIGHTLY_RUSTUP_BIN, 'rustc.exe');

// RUSTC_BOOTSTRAP=1 闂備胶顭堢换瀣归崶顒夋晩?stable 闁诲氦顫夐幃鍫曞磿闁秴鐭楅柛褎顨嗛悡锝夋煕濞嗗秴鍔氶柍璇茬箻�?-Zbuild-std / -Zjson-target-spec
// 闂備焦瀵х粙鎴︽偋閹版澘鍚规繝濠傛噳閸嬫挾鎲撮崟顓犲彎缂?JSON target 闂傚倸鍊稿ú鐘诲磻閹剧粯鍋￠柡鍥ㄧ缁佹壆绱掔紒妯煎�?unstable flag闂備焦瀵х粙鎺楁儗濮濈ld-std 缂傚倸鍊搁崐褰掓偋閻愮儤鍎婄憸鏂款嚕娴犲鐐婄憸宥呪枍濞嗘挸绠归悗娑櫳戦幆鍫㈢磼?
const RUSTC_BOOTSTRAP = '1';
const ROOT      = __dirname;

// redoxfs 闁诲氦顫夐悺鏇犱焊椤忓浂鏆伴梻浣哄帶鎼存粎绱撳杈ㄥ闁绘柨鎽滈々鐑芥煙閹咃紞婵ǜ鍔戦�?redoxfs-0.9.1-fixed 婵犵數濮嶉崟顐㈩潕闂佺粯鐗楃划鎾诲极瀹ュ應妲堟俊顖氭惈缁额參鏌ｆ惔銈庢綈閽冮亶鏌?redoxfs-ar
// 闂備焦瀵х粙鎴︽偋韫囨稑鏋侀柕鍫濇噳�?`redoxfs-ar DISK FOLDER`闂備焦瀵х粙鎴λ囬鐐偨?mk_redoxfs_disk.js 闂備胶鎳撻悘姘跺箰閸濄儮鍋撻崹顐€跨€殿喕绮欓幃鐑藉级鐠恒劉鍋撴繝姘厱闁哄秲鍔嬮懜顏堟煃?
// 不预设 REDOXFS_AR：clean 会删除 vendored target/，预设路径会变成悬空
// ENOENT。mk_redoxfs_disk.js 的 vendoredArchiver() 会按需自动重建。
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
const DYNAMIC_BUILD_STD_ARGS = [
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
function declaredEntries(section) {
    return (IMAGE_CONFIG[section]?.list || []).map(entry => ({
        name: entryName(entry),
        buildTarget: typeof entry === 'object' && entry.build_target
            ? entry.build_target
            : IMAGE_CONFIG[section]?.build_target,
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
// 闂備胶顭堢换鍫ュ礉閹达箑�?std 缂傚倷绀侀鍛搭敄閸涱垵濮虫い鎾卞灪閺咁剟鏌涢锝囩畵鐞氱喖姊虹拠鈥冲幐缂佽埖宀搁獮妤佺附缁嬭法顔婇梺闈涱槶閸庢挳宕哄畝鍕厵妞ゆ垼鍎婚崗宀€绱掗鎯у妺缂佸顦甸崺鈧い鎺戝閸戠娀鏌涢弴銊ヤ簽缂佹唻绠撻弻銊モ槈濮楀棙顎嗙紓渚€浜舵禍鍫曞箖椤忓牜鏁嗛柛灞剧矊缂嶅嫰姊洪悜鈺傛珦闁哥姵鐗滅槐鐐差吋婢跺鍓梺鍛婃处閸嬪嫯顤勯梻浣筋嚃閸忔稓绮堟担瑙勫弿闁绘劕鐡ㄦ慨婊堟煢濡警妲归柣婵勫€栫换娑㈠级閹搭厼鍓甸梺浼欏瘜閸ㄥ磭鍒掑▎鎴斿亾閿濆簼绨界�?
// 闂備焦瀵х粙鎴濐焽閹灐prog/dynerror/dynlargeimage/dynlargesymbols闂備焦瀵х粙鎴λ囬柆宥呮�?buildDynamicTests 闂備礁鎲￠〃鍡椕哄鍛亾濮樼厧寮€殿喗鎮傚畷鐔碱敃閵堝洤顦╅梻浣瑰缁嬫垿鎯岄崒姘肩劷?workspace 闂備胶鎳撻悺銊╁礉閺囥垹绠熼柟鎯版�?
const ALL_STD_PACKAGES = [...new Set(
    [...FORMA_STD_PACKAGES, ...DYNAMIC_PACKAGES].filter(name =>
        !['dynprog', 'dynerror', 'dynlargeimage', 'dynlargesymbols'].includes(name)),
)];
let FORMA_STD_TOOLCHAIN;

// -Zbuild-std 的 std 依赖图不继承 workspace [patch]（cargo 警告 "patch was
// not used in the crate graph"），std 会对接上游 libc 而缺少 forma SYS_* 常
// 量；构建 std 时必须显式传入这些补丁。
const PATCH_SOURCES = {
    libc: 'userspace/libc',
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
        // RUSTC_BOOTSTRAP=1 �?stable 闁诲氦顫夐幃鍫曞磿闁秴鐭楅柛褎顨嗛悡锝夋煟閹伴潧澧璺虹Ч閺?-Zbuild-std / -Zjson-target-spec�?
        // 闂備礁鎼崯鐗堟叏妤ｅ喚鏁婇柟瀵稿У鐎氼剟鏌涢幇鍏哥凹闁哄棗绻橀弻锟犲磼濠垫劖缍堝┑鈥冲级閹倸鐣烽妷鈺傛櫆闁芥ê顦遍崐鎺撶�?env闂備焦瀵х粙鎴︽儗閸岀偛绀傛俊顖濄€€閺嬫牠鏌曟繛鍨姎鐎殿喗濞婇幃褰掑炊閵夈儱濮庨悷婊勬緲椤︾敻寮诲畝鍐杸閻庯急鍐у�?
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
        console.error(`\n[build.js] 闂備礁鎲＄粙鎺楀垂濠靛绠柕鍫濇缁剁偤寮堕崼顐函鐞?(exit ${r.status}): ${cmd} ${args.join(' ')}`);
        if (r.error) console.error(`[build.js] spawn error: ${r.error.code || r.error.name}: ${r.error.message}`);
        if (r.signal) console.error(`[build.js] terminated by signal: ${r.signal}`);
        throw new BuildError(`command failed (${r.status ?? 'unknown'}): ${cmd} ${args.join(' ')}`);
    }
    return r;
}

function buildKernel() {
    console.log('==> [1/3] 缂傚倸鍊搁崐褰掓偋閻愮儤鍎婄憸鏂跨暦濮椻偓瀹曘劑顢欓幆褜妫?(release, x86_64-unknown-none)...');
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
    // LibOS �?userspace workspace 闂備胶鎳撻悺銊╁礉閺囥垹绠熼柟鎯板Г閺咁剛鈧厜鍋撻柛鏇ㄥ墻閸?workspace 濠电偞鍨堕幐鎾磻閹剧粯鍋ｇ憸鏃埶夐幘鑸殿潟妞ゅ繐妫欑€氭岸鏌熼幖顓炵仯缂佲偓閸曨垱�?rt/alloc闂備焦瀵х粙鎴λ囬銏犵劦?
    console.log('==> [2/3] 缂傚倸鍊搁崐褰掓偋閻愮儤�?LibOS + Userspace (release, Forma std)...');
    // Serialize no_std user binary links; Windows GNU lld can crash when
    // several workspace linkers run concurrently.
    const legacyExcludes = [
        ...FORMA_STD_PACKAGES,
        ...UUTILS_COMMANDS,
        ...DYNAMIC_PACKAGES,
        'forma-std-app',
        // forma-std-app 聚合 forma-std 工作区构建入口；futextest / ipctest 为 std 层回归程序。
        'futextest', 'ipctest',
    ];
    sh('cargo', [
        'build', '--release', '--workspace',
        ...legacyExcludes.flatMap(name => ['--exclude', name]),
        ...DYNAMIC_BUILD_STD_ARGS,
    ], {
        cwd: USER_DIR,
        // dalek 4.1.3 在 stable 下需要固定工具链，统一用 1.97.0 构建。
        env: {
            ...process.env,
            RUSTUP_TOOLCHAIN: '1.97.0-x86_64-unknown-linux-gnu',
        // dalek 4.1.3 的 target feature 检测会误选 simd 后端，这里强制 serial 并显式开启相关 cfg。
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd'
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd',
            CARGO_BUILD_JOBS: '1',
        },
    });
    // 闂備礁鎲￠弻锝夊礉瀹ュ鐒垫い鎴ｅ劵閸忓瞼绱掗鑲┬ｇ紒鍌涘笧閹峰宕烽鐙€妲眑ibsystem/dynlinker/闂備浇顫夋禍浠嬪垂娴犲绠柨鐔哄У閺咁剙顭跨捄鐚村伐閻㈩垬鍎甸弻锛勨偓锝庝簻椤忊晝绱撻崒娑欏磳闁轰礁绉堕埀顒€婀遍悞�?缂傚倷绀侀鍛搭敄閸涱垵濮虫い鎾卞灪閻擄綁鏌ｉ幇闈涘濠㈣泛绉撮妴鎺戭潩椤撶姷鐣剧�?libsystem�?
    buildDynamicTests();
    buildFormaStdPackages(ALL_STD_PACKAGES);
    if (!skipUutils) buildUutils();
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
        '--config', 'patch.crates-io.libc.path="' + cargoPath(path.join(ROOT, 'userspace', 'libc')) + '"',
        '--config', 'patch.crates-io.rustix.path="' + cargoPath(path.join(ROOT, 'third_party', 'rustix')) + '"',
        '--config', 'patch.crates-io.nix.path="' + cargoPath(path.join(ROOT, 'third_party', 'nix')) + '"',
        '--config', 'patch.crates-io.uucore.path="' + cargoPath(path.join(ROOT, 'third_party', 'uucore-0.12.0')) + '"',
        '--config', 'patch.crates-io.getrandom.path="' + cargoPath(path.join(ROOT, 'third_party', 'getrandom-0.4.3')) + '"',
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
            FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libsystem', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd --cfg feature="restricted_std" --cfg rustix_use_libc --cap-lints warn -C link-arg=-pie -Z force-unstable-if-unmarked ' + runtimeExports + ' ' + runtimeAllowUndefined,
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
        // build-std 的 std 依赖图需要显式 forma 补丁（见 PATCH_SOURCES 注释）。
        ...Object.entries(PATCH_SOURCES).flatMap(([pkg, rel]) =>
            ['--config', `patch.crates-io.${pkg}.path="${cargoPath(path.join(ROOT, rel))}"`]),
        // std 闂備礁鎲￠崝鏇㈠箠鎼达絿�?backtrace �?gimli 缂傚倷鐒﹂〃鎰不閹达絻浜归柛褎顨呯粈宀勬煛瀹ュ骸澧伴柣鏂挎噽閳ь剙鐏氬妯尖偓姘緲閵嗘帡宕滄担鐟版�?object/addr2line闂備焦瀵х粙鎺旂矙閹寸姵�?backtrace feature 濠电偞鍨堕幐鎾磻閹炬惌娈介柣鎰硾閻撴劙鏌ｆ惔顔肩仩妞ゆ洘鐟╅幃顔锯偓闈涙憸椤︹晝绱撴担楦挎闁搞劑浜堕幃妤咁敍濮樼厧娈樺┑鐐叉▕娴滄粎鏁畷鍥╃＝闁告劖鍎冲▍娆戠�?
        '-Zbuild-std-features=compiler-builtins-mem',
        '-Zjson-target-spec',
    ];
    for (const name of selected) args.push('-p', name);
    if (process.env.FORMA_OFFLINE === '1') args.push('--offline');
    sh(FORMA_STD_TOOLCHAIN.cargo, args, {
        cwd: USER_DIR,
        env: {
            ...process.env,
            RUSTC_BOOTSTRAP,
            RUSTC: FORMA_STD_TOOLCHAIN.rustc,
            // std/build.rs 依据 STD_ENV_ARCH 生成架构相关代码，须与 build-std 目标一致。
            STD_ENV_ARCH: 'x86_64',
            FORMA_SYSTEM_LIB_DIR: path.join(ROOT, 'userspace', 'libsystem', 'target', 'x86_64-forma-dynamic', 'release', 'deps'),
            // build-std：std 启用 backtrace_in_libstd。
            // gimli/object/addr2line 等 unwind 依赖经补丁源解析，避免 build.rs 现场重编。
            RUSTFLAGS: process.env.RUSTFLAGS
                ? process.env.RUSTFLAGS + ' --cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd -C link-arg=-pie -Z force-unstable-if-unmarked'
                : '--cfg curve25519_dalek_backend="serial" --cfg curve25519_dalek_bits="64" --cfg feature="precomputed-tables" --cfg f16_enabled --cfg backtrace_in_libstd -C link-arg=-pie -Z force-unstable-if-unmarked',
            CARGO_BUILD_JOBS: '1',
            CARGO_TARGET_DIR: path.join(ROOT, DYNAMIC_BUILD.artifact_dir, '..', '..'),
        },
    });
}

    // Build only selected workspace packages; shared dynrt dependencies remain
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
    const args = ['build', '--release', ...DYNAMIC_BUILD_STD_ARGS];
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
    // 闂備礁鎲￠弻锝夊礉瀹ュ鐒垫い鎴ｅ劵閸忓瞼绱掗鑲┬ｇ紒鍌涘笧閹瑰嫰宕崟顐㈢船闂備礁鎼鍛偓姘煎墰缁辨捇骞樼紒妯绘珫闂佺鍛杽d 缂傚倷绀侀鍛搭敄閸涱垵濮虫い鎾卞灪閻擄綁鏌ｉ幇闈涘濠㈣泛绉撮妴鎺戭潩椤撶姷鐣剧�?libsystem闂備焦瀵х粙鎴βㄩ埀顒傜磼鏉堛劎绠炵€规洘锚椤撳ジ宕卞▎灞戒壕妞ゆ牗鍑归崵鍫熺箾瀹割喕绨撮柛瀣尰瀵板嫭寰勬惔鈥崇畱闂?std 缂傚倷绀侀鍛搭敄閸涱垵濮虫い鎾卞灩杩?
    buildDynamicTests();
    buildFormaStdPackages(selected.filter(name => ALL_STD_PACKAGES.includes(name)));
    if (!skipUutils && selected.some(name => UUTILS_COMMANDS.includes(name))) buildUutils();
}

function buildDynamicTests() {
    console.log('==> 闂備礁鎼鍛偓姘煎墰缁辨捇骞樼拠鑼槷闂侀潧顭懙褰掑磻閹惧鐟归柍褜鍓熼獮妤佺附缁嬭法顔婇梺闈涱槶閸庤尙绮堥埀顒勬偡濠婂懎顣奸悽顖滃仧閸掓帒顓奸崱娆樻�?..');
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
            // build-std 的 std 依赖图需要显式 forma 补丁（见 PATCH_SOURCES 注释）。
            for (const pkg of Object.keys(PATCH_SOURCES)) {
                args.push('--config',
                    `patch.crates-io.${pkg}.path="${cargoPath(path.join(ROOT, PATCH_SOURCES[pkg]))}"`);
            }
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
    }
}

// Rust stable does not expose ELF weak definitions as a source-level feature.
// Patch only the generated ELF dynsym binding after linking; the input is
// validated as ELF64 little-endian and no source or third-party artifact is
// modified.
function weakenElfDynamicSymbol(file, symbolName) {
    // 婵犵數鍋涢張顒勬偡瑜旈、娆撳醇閵夛箑鍓﹂梺鍛婁緱閸垳妲愰敃鍌涚厵妞ゆ挻绮岄悘鈺傘亜閿旂晫鍙€闁轰礁绉撮～銏ゆ儘閻㈢禍ase 闂備礁鎼粔鍫曘€佹繝鍥风稏?rename 闂備礁鎲￠崝鏍偡閵夈儺鐒介柡宥庡幗閺咁剟鏌涜绡搕a闂備焦瀵х粙鎴λ囬弶娆炬富闁稿瞼鍋為弲顒勬倶閻愯泛浜归柣顓滃€濋弻娑橆潩椤掑倻浼囧┑鐐插级婵粙�?deps/*.tmp* 闂備胶鎳撻悘姘跺磿閸愯娲冀椤撶喎鍓?ELF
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
    } catch (e) { /* 闂備礁鎼崐绋棵洪敐鍛瀻闁靛骏绱曢埢鏃傗偓骞垮劚閹虫劙骞楅悩缁樼厱闁挎柨鎼俊鍧楁煟閳╁啫鐏撮柡浣哥Т閻ｆ繈鍩€椤掑嫬鏋侀弶鍫涘妿閳绘棃鎮楅敐搴′簼闁绘挻鐟╅弻鈥愁吋韫囨洜鐦堥梺缁樼⊕閻熲晠鐛惔銊ノㄩ柍鍝勫€瑰�?*/ }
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
            // Windows/NTFS 闂備胶顭堥鍫濃枖濞戙垺鍎嶉柣銏㈩焾缁狀垶鏌熼悜妯烩拻闁告绮撻弻娑樜熼悡搴㈢€诲┑鐘亾闁圭虎鍠栫紒鈺呮煟閻斿搫顣奸柛濠冨▕閺屻劌鈽夊Ο鐓庮暫閻熸粍澹嗛崑銈咁嚕婵犳艾绀嬫い鎺嶇缁憋箓姊绘担鐟扮祷闁挎洏鍎靛顒佺瑹閳ь剟鐛€ｎ喖鍐€闁靛鍎哄Λ渚€姊虹涵鍜佸殭缂佺粯锕㈠銊╂晲婢跺娅栨繝銏ｅ煐缁嬫挾�?
            // 闂備焦鎮堕崕鎶藉磻閵堝鐒垫い鎴ｆ娴滅偓绻涢幋鐐村鞍婵＄偘绮欓崺鈧い鎺嶇婵洦绻涚亸鏍у⒉鐎垫澘瀚濂稿川椤撶姴骞€闂備焦瀵х粙鎴炵附閺冨倹宕叉慨妯块哺鐎氭艾霉閿濆懏璐￠柍褜鍓﹂崹浼搭敋濞嗘挻鍊绘俊顖滅帛濮ｅ棝鏌ｈ箛鎾剁鐟滄壆鍋熺划顓熷緞鐏炴儳浠忓銈嗗姂閸婃绂掑鍫熺厸闁告劑鍔庨崺锝夋煛閳ь剟鏁愭径瀣壓闂佸搫顦伴崹鍓佺礊鎼淬劍鐓?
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
    console.log('\n==> 闂備礁鎼鍛偓姘煎墰缁辨捇骞橀崹娑樹壕闁荤喓澧楀﹢浼存煕? ' + DISK);
}

function doBuildNoUutils() {
    doDynamicBuild(null, { skipUutils: true });
    console.log('\n==> 闂備礁鎼鍛偓姘煎墰缁辨捇骞橀崹娑樹壕闁荤喓澧楀﹢浼存煕閵婏箑鍝洪柡浣哥Ч瀹曠厧鈹戦崱妤侇吋闂佽崵濮撮幖顐︽偪閸モ晜宕?uutils�? ' + DISK);
}

function doRun() {
    doBuild();
    console.log('\n==> 闂備礁鎲￠崙褰掑垂閻楀牊鍙?QEMU (GTK, keyboard grab on hover)...');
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
    console.log('   闂備礁鎲＄敮鐐寸箾閳ь剚绻?' + (path.relative(ROOT, p) || '.'));
}

function removeFileIfPresent(file) {
    if (!fs.existsSync(file)) return;
    fs.rmSync(file, { force: true });
    console.log('   闂備礁鎲＄敮鐐寸箾閳ь剚绻?' + path.relative(ROOT, file));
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
    const abiDir = path.join(ROOT, 'abi', 'src');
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
    const scanRoots = [path.join(ROOT, 'src'), path.join(ROOT, 'userspace')];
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
                        // 经 patch 引入的依赖节点不注入 core 依赖边（forma-abi
                        // 会 E0463），因此 libc 保留 #[path] 文件包含。
                        if (rel.startsWith('userspace' + path.sep + 'libc')) continue;
                        problems.push(`#[path] include of abi (use the forma-abi crate): ${rel}: ${line.trim()}`);
                    }
                    if (/"rax"\)\s+\d+u64/.test(line) || /syscall\w*\(\s*\d+\s*[,)]/.test(line)) {
                        problems.push(`raw numeric syscall: ${rel}: ${line.trim()}`);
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
    console.log('==> 清理 boot 临时镜像...');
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
    case 'verify': doVerify(); break;
    default:
        console.log('闂備焦妞垮鍧楀礉瀹ュ洦鍏? node build.js [check|build|build-no-uutils|run|test|test-no-uutils|dynamic-test|clean]');
        process.exit(1);
}
