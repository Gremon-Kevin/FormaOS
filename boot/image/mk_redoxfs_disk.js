#!/usr/bin/env node
'use strict';

// Build a bootable FormaOS image whose root partition is RedoxFS.

const cp = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..', '..');
const BOOT = __dirname;
const CONFIG = JSON.parse(fs.readFileSync(path.join(BOOT, 'image_config.json'), 'utf8'));
const KMOD_MANIFEST = require('./kmod_manifest');
const SECTOR = 512;
const ROOT_LBA = 1024;
// 根文件系统容量。RedoxFS 从镜像尾部推算可用空间（256 MiB 盘 ≈ 200 MB FS），
// 2026-10-28 加 fdraceprobe 后把 200 MB 撑满，redoxfs 返回 ENOSPC——在 Windows
// 上 io::Error 的 raw code 也是 28，显示成「打印机缺纸」，极易误判成磁盘满/
// 权限问题。留 50% 余量。
// 2026-12-11 又撑满一次：files 换成真输入控件（objectui-kit 静态进二进制）
// 后单个 app 29.5 MB，384 MiB 的根分区写不下 → 抬到 512 MiB（同样留 ~50%）。
const DISK_BYTES = Number(process.env.FORMA_DISK_BYTES) || 512 * 1024 * 1024;
const TEMP = path.join(BOOT, `.redoxfs-image-${process.pid}`);
// 私钥本地保存(gitignored)；不存在时构建期自动生成一对 Ed25519，并把
// 公钥写进镜像的 fpm trust store（runtime key）。这样 generation/closure
// 可验签，dynlinker 走 launch-closure 快路径，而不是每个动态程序都做
// 全库 digest 校验（TCG 下单服务启动差 ~0.5–1 s）。
// 可用 FORMAOS_CACHE_PRIVATE_KEY / FORMAOS_CACHE_PUBLIC_KEY 覆盖。
const CACHE_PRIVATE_KEY_FILE = path.join(__dirname, '.formaos-cache-key.pem');
function ensureCacheKey() {
    let privateKey = process.env.FORMAOS_CACHE_PRIVATE_KEY;
    if (!privateKey && fs.existsSync(CACHE_PRIVATE_KEY_FILE)) {
        privateKey = fs.readFileSync(CACHE_PRIVATE_KEY_FILE, 'utf8');
    }
    if (!privateKey) {
        const pair = crypto.generateKeyPairSync('ed25519');
        privateKey = pair.privateKey.export({ format: 'pem', type: 'pkcs8' }).toString();
        fs.writeFileSync(CACHE_PRIVATE_KEY_FILE, privateKey, { mode: 0o600 });
        if (!process.env.FORMAOS_CACHE_PUBLIC_KEY) {
            process.env.FORMAOS_CACHE_PUBLIC_KEY = pair.publicKey
                .export({ format: 'der', type: 'spki' }).subarray(-32).toString('hex');
        }
        console.log('build: generated dynlinker cache key (.formaos-cache-key.pem)');
    } else if (!process.env.FORMAOS_CACHE_PUBLIC_KEY) {
        const pub = crypto.createPublicKey(crypto.createPrivateKey(privateKey))
            .export({ format: 'der', type: 'spki' }).subarray(-32).toString('hex');
        process.env.FORMAOS_CACHE_PUBLIC_KEY = pub;
    }
    return privateKey;
}
ensureCacheKey();
// 默认信任锚；通常由上面的自动生成/环境变量提供。
const TRUSTED_CACHE_PUBLIC_KEY = process.env.FORMAOS_CACHE_PUBLIC_KEY
    || '912fdabfc102bf46e6ea3f631fe977e520efd11fb6d75895fb152cf1c8398da1';
// fpm package dev key：构建期生成并注入 role=package 的信任条目，并用于
// 签名测试包（/Config/fpm/pkgcache/hello.fap）。私钥 gitignored。
const PACKAGE_PRIVATE_KEY_FILE = path.join(__dirname, '.formaos-package-key.pem');
const PACKAGE_KEY_ID = 'forma-package-dev';
let PACKAGE_KEY_CACHE = null;

function packageKey() {
    if (PACKAGE_KEY_CACHE) return PACKAGE_KEY_CACHE;
    let privateKey;
    if (fs.existsSync(PACKAGE_PRIVATE_KEY_FILE)) {
        privateKey = crypto.createPrivateKey(fs.readFileSync(PACKAGE_PRIVATE_KEY_FILE));
    } else {
        privateKey = crypto.generateKeyPairSync('ed25519').privateKey;
        fs.writeFileSync(
            PACKAGE_PRIVATE_KEY_FILE,
            privateKey.export({ format: 'pem', type: 'pkcs8' }),
        );
        console.log('redoxfs-image: generated fpm package dev key (.formaos-package-key.pem)');
    }
    const publicDer = crypto.createPublicKey(privateKey).export({ format: 'der', type: 'spki' });
    PACKAGE_KEY_CACHE = {
        privateKey,
        publicKeyHex: publicDer.subarray(-32).toString('hex'),
    };
    return PACKAGE_KEY_CACHE;
}

function fail(message) { throw new Error(`redoxfs-image: ${message}`); }
function run(command, args, cwd = ROOT) {
    const result = cp.spawnSync(command, args, { cwd, stdio: 'inherit' });
    if (result.error) fail(`${command}: ${result.error.message}`);
    if (result.status !== 0) fail(`${command} failed (${result.status})`);
}
function mode(value, fallback) {
    return value === undefined ? fallback : (typeof value === 'string' ? parseInt(value, 8) : value);
}
function entryName(entry) { return typeof entry === 'string' ? entry : entry.name; }
function source(entry, section) {
    const name = entryName(entry);
    if (typeof entry === 'object' && entry.source_path) return path.resolve(ROOT, entry.source_path);
    const target = (typeof entry === 'object' && entry.build_target) || section.build_target || 'legacy';
    const artifactDir = CONFIG.build?.targets?.[target]?.artifact_dir || section.source_dir;
    return artifactDir ? path.resolve(ROOT, artifactDir, name) : null;
}
function substitute(text) {
    return text.replace(/\$\{(\w+)\}/g, (_, key) => CONFIG.variables?.[key] ?? `\${${key}}`);
}
function putFile(root, destination, sourcePath, permissions) {
    const output = path.join(root, ...destination.split('/').filter(Boolean));
    fs.mkdirSync(path.dirname(output), { recursive: true });
    fs.copyFileSync(sourcePath, output);
    fs.chmodSync(output, permissions);
}

function putSharedFile(root, destination, sourcePath, permissions, canonical) {
    const output = path.join(root, ...destination.split('/').filter(Boolean));
    fs.mkdirSync(path.dirname(output), { recursive: true });
    if (canonical) {
        const target = path.relative(path.dirname(output), canonical) || path.basename(canonical);
        try {
            // Preferred: a real symbolic link, stored by redoxfs-ar as one inode
            // shared by every multicall alias.
            fs.symlinkSync(target, output, 'file');
        } catch (error) {
            // Windows needs Developer Mode/elevation for symlinks; some hosts
            // return ENOENT. A same-volume hard link needs no privilege and is
            // still a real executable alias (argv[0] is preserved); redoxfs-ar
            // does not dedup hard links, so this costs one copy per alias.
            if (process.platform === 'win32' && ['EPERM', 'EACCES', 'ENOENT'].includes(error.code)) {
                try {
                    fs.linkSync(canonical, output);
                } catch (_) {
                    fs.copyFileSync(canonical, output);
                    fs.chmodSync(output, permissions);
                }
            } else {
                throw error;
            }
        }
    } else {
        fs.copyFileSync(sourcePath, output);
        fs.chmodSync(output, permissions);
    }
    return canonical || output;
}

function elfMetadata(bytes) {
    if (bytes.length < 64 || bytes.toString('ascii', 1, 4) !== 'ELF' || bytes[4] !== 2 || bytes[5] !== 1) return null;
    const phoff = Number(bytes.readBigUInt64LE(32));
    const phentsize = bytes.readUInt16LE(54);
    const phnum = bytes.readUInt16LE(56);
    const loads = [];
    let dynamic = null;
    for (let i = 0; i < phnum; i++) {
        const at = phoff + i * phentsize;
        if (at + 56 > bytes.length) return null;
        const type = bytes.readUInt32LE(at);
        const flags = bytes.readUInt32LE(at + 4);
        const off = Number(bytes.readBigUInt64LE(at + 8));
        const va = Number(bytes.readBigUInt64LE(at + 16));
        const filesz = Number(bytes.readBigUInt64LE(at + 32));
        const memsz = Number(bytes.readBigUInt64LE(at + 40));
        if (type === 1) loads.push({ off, va, filesz, memsz, flags });
        if (type === 2) dynamic = { off, filesz };
    }
    if (!loads.length || !dynamic) return null;
    const min = Math.min(...loads.map(load => Math.floor(load.va / 4096) * 4096));
    const max = Math.max(...loads.map(load => Math.ceil((load.va + load.memsz) / 4096) * 4096));
    const vaToOffset = value => {
        const load = loads.find(candidate => value >= candidate.va && value < candidate.va + candidate.filesz);
        return load ? load.off + value - load.va : null;
    };
    const tags = new Map();
    for (let at = dynamic.off; at + 16 <= dynamic.off + dynamic.filesz && at + 16 <= bytes.length; at += 16) {
        const tag = Number(bytes.readBigInt64LE(at));
        const value = Number(bytes.readBigUInt64LE(at + 8));
        if (tag === 0) break;
        tags.set(tag, value);
    }
    const strings = vaToOffset(tags.get(5));
    const symbols = vaToOffset(tags.get(6));
    const syment = tags.get(11) || 24;
    const hash = vaToOffset(tags.get(4));
    const count = hash !== null && hash + 8 <= bytes.length ? Math.min(bytes.readUInt32LE(hash + 4), 65536) : 0;
    const text = offset => {
        if (strings === null || offset < 0 || strings + offset >= bytes.length) return null;
        let end = strings + offset;
        while (end < bytes.length && bytes[end] !== 0) end++;
        return bytes.subarray(strings + offset, end);
    };
    const exports = [];
    for (let i = 0; symbols !== null && i < count; i++) {
        const at = symbols + i * syment;
        if (at + 24 > bytes.length) break;
        const name = text(bytes.readUInt32LE(at));
        const info = bytes[at + 4];
        const shndx = bytes.readUInt16LE(at + 6);
        if (name && name.length && shndx !== 0 && (info >> 4) <= 2) {
            exports.push({
                name: name.toString('hex'),
                value: Number(bytes.readBigUInt64LE(at + 8)),
                size: Number(bytes.readBigUInt64LE(at + 16)),
                bind: info >> 4,
                type: info & 0xf,
            });
        }
    }
    const relocations = [];
    const rela = vaToOffset(tags.get(7));
    const relaEnt = tags.get(9) || 24;
    const relaSize = Math.min(tags.get(8) || 0, 2 * 1024 * 1024);
    for (let at = rela; rela !== null && at + relaEnt <= rela + relaSize && at + 24 <= bytes.length; at += relaEnt) {
        const info = bytes.readBigUInt64LE(at + 8);
        relocations.push({
            offset: Number(bytes.readBigUInt64LE(at)),
            type: Number(info & 0xffffffffn),
            symbol: Number(info >> 32n),
            addend: Number(bytes.readBigInt64LE(at + 16)),
        });
    }
    return { min, max, exports, relocations };
}

function writeSystemCache(root) {
    const cacheDir = path.join(root, 'State', 'cache');
    fs.mkdirSync(cacheDir, { recursive: true });
    const libraryDir = path.join(root, 'System', 'lib');
    if (!fs.existsSync(libraryDir)) return;
    const entries = fs.readdirSync(libraryDir, { withFileTypes: true })
        .filter(entry => entry.isFile() && entry.name.endsWith('.so'))
        .sort((left, right) => left.name.localeCompare(right.name));
    const lines = ['FORMAOS-SOCACHE 1'];
    const packed = [];
    const packedLines = ['FORMAOS-SHARED 1', 'PAGESIZE=4096'];
    const packedMapLines = ['FORMAOS-SHARED 1', 'PAGESIZE=4096'];
    let packedOffset = 0;
    for (const entry of entries) {
        const input = path.join(libraryDir, entry.name);
        const bytes = fs.readFileSync(input);
        const digest = crypto.createHash('sha256').update(bytes).digest('hex');
        lines.push(`${digest} /System/lib/${entry.name}`);
        packedOffset = Math.ceil(packedOffset / 4096) * 4096;
        const mapLine = `${digest} /System/lib/${entry.name} ${packedOffset} ${bytes.length}`;
        packedLines.push(mapLine);
        packedMapLines.push(mapLine);
        const metadata = elfMetadata(bytes);
        if (metadata) {
            packedLines.push(`LAYOUT /System/lib/${entry.name} ${metadata.min} ${metadata.max}`);
            for (const item of metadata.exports) {
                packedLines.push(`EXPORT /System/lib/${entry.name} ${item.name} ${item.value} ${item.size} ${item.bind} ${item.type}`);
            }
            for (const item of metadata.relocations) {
                packedLines.push(`RELOC /System/lib/${entry.name} ${item.offset} ${item.type} ${item.symbol} ${item.addend}`);
            }
        }
        packed.push({ offset: packedOffset, bytes });
        packedOffset += bytes.length;
    }
    const output = path.join(root, 'State', 'cache', 'dynlinker.socache');
    fs.mkdirSync(path.dirname(output), { recursive: true });
    fs.writeFileSync(output, `${lines.join('\n')}\n`);
    fs.chmodSync(output, 0o644);
    const sharedOutput = path.join(root, 'State', 'cache', 'dynlinker.shared');
    const sharedIndex = path.join(root, 'State', 'cache', 'dynlinker.shared.index');
    const sharedMap = path.join(root, 'State', 'cache', 'dynlinker.shared.map');
    const sharedBytes = Buffer.alloc(packedOffset);
    for (const image of packed) image.bytes.copy(sharedBytes, image.offset);
    fs.writeFileSync(sharedOutput, sharedBytes);
    fs.chmodSync(sharedOutput, 0o444);
    fs.writeFileSync(sharedIndex, `${packedLines.join('\n')}\n`);
    fs.chmodSync(sharedIndex, 0o444);
    fs.writeFileSync(sharedMap, `${packedMapLines.join('\n')}\n`);
    fs.chmodSync(sharedMap, 0o444);

    // A signed generation is optional for local development, but stale
    // generations are never allowed to survive an unsigned rebuild.
    const generation = path.join(root, 'State', 'cache', 'dynlinker.generation');
    const closure = path.join(root, 'State', 'cache', 'dynlinker.closure');
    const privateKey = process.env.FORMAOS_CACHE_PRIVATE_KEY
        || (fs.existsSync(CACHE_PRIVATE_KEY_FILE)
            ? fs.readFileSync(CACHE_PRIVATE_KEY_FILE, 'utf8')
            : undefined);
    if (!privateKey) {
        try { fs.rmSync(generation, { force: true }); } catch {}
        try { fs.rmSync(closure, { force: true }); } catch {}
        return;
    }
    const digests = entries.map(entry => crypto
        .createHash('sha256')
        .update(fs.readFileSync(path.join(libraryDir, entry.name)))
        .digest('hex'));
    const sharedDigest = crypto.createHash('sha256').update(sharedBytes).digest('hex');
    const generationId = crypto
        .createHash('sha256')
        .update(digests.join(''))
        .digest('hex')
        .slice(0, 32);
    const body = [
        'FORMAOS-GENERATION 1',
        `ID=${generationId}`,
        'TARGET=x86_64-forma',
        'ABI=1',
        'PAGESIZE=4096',
        `SHARED=${sharedDigest}`,
        ...digests.map(digest => `IMAGE=${digest}`),
        '',
    ].join('\n');
    let signature;
    try {
        const keyObject = crypto.createPrivateKey(privateKey);
        const publicDer = crypto.createPublicKey(keyObject).export({ format: 'der', type: 'spki' });
        if (publicDer.subarray(-32).toString('hex') !== TRUSTED_CACHE_PUBLIC_KEY) {
            throw new Error('private key does not match dynlinker trusted public key');
        }
        signature = crypto.sign(null, Buffer.from(`${body}`, 'utf8'),
            keyObject).toString('hex');
    } catch (error) {
        throw new Error(`invalid FORMAOS_CACHE_PRIVATE_KEY: ${error.message}`);
    }
    fs.writeFileSync(generation, `${body}SIG=${signature}\n`);
    fs.chmodSync(generation, 0o644);

    const closureBody = [
        'FORMAOS-CLOSURE 1',
        `GENERATION=${generationId}`,
        ...entries
            .map((entry, index) => ({ entry, index }))
            .filter(({ entry }) => entry.name !== 'dynlinker.so')
            .map(({ entry, index }) => `IMAGE=${digests[index]} /System/lib/${entry.name}`),
        '',
    ].join('\n');
    const closureSignature = crypto.sign(null, Buffer.from(closureBody, 'utf8'),
        crypto.createPrivateKey(privateKey)).toString('hex');
    fs.writeFileSync(closure, `${closureBody}SIG=${closureSignature}\n`);
    fs.chmodSync(closure, 0o644);
}

function resolveHostTool(name, envName) {
    const configured = process.env[envName];
    if (configured) return configured;

    const executable = process.platform === 'win32' ? `${name}.exe` : name;
    const pathEntries = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
    for (const dir of pathEntries) {
        const candidate = path.join(dir, executable);
        if (fs.existsSync(candidate)) return candidate;
    }

    const redoxfsDir = process.env.REDOXFS_DIR;
    if (redoxfsDir) {
        for (const profile of ['release', 'debug']) {
            const candidate = path.join(redoxfsDir, 'target', profile, executable);
            if (fs.existsSync(candidate)) return candidate;
        }
    }
    return null;
}

// 宿主三元组/工具链：与 build.js 同一规则（不写死机器通道名）。
function hostTriple() {
    const r = require('child_process').spawnSync(process.env.FORMA_RUSTC || 'rustc', ['-vV'], { encoding: 'utf8' });
    const m = r.status === 0 && /host:\s*(\S+)/.exec(r.stdout);
    if (m) return m[1];
    return process.platform === 'win32' ? 'x86_64-pc-windows-gnu' : 'x86_64-unknown-linux-gnu';
}

function hostToolchain(host) {
    if (process.env.FORMA_RUSTUP_TOOLCHAIN) return process.env.FORMA_RUSTUP_TOOLCHAIN;
    return process.platform === 'win32'
        ? `nightly-${host.replace(/-msvc$/, '-gnu')}`
        : 'nightly';
}

// 从 vendored redoxfs 源码树构建宿主机 archiver（缺失时自愈：clean 会递归
// 删除仓库内所有 target/ 目录，包括本工具的构建产物）。
function vendoredArchiver() {
    if (process.platform !== 'win32') return null;
    const manifest = path.join(ROOT, 'third_party', 'redoxfs', 'Cargo.toml');
    if (!fs.existsSync(manifest)) return null;
    const target = hostTriple();
    const binary = path.join(ROOT, 'third_party', 'redoxfs', 'target', target, 'release', 'redoxfs-ar.exe');
    if (fs.existsSync(binary)) return binary;

    const toolchain = hostToolchain(target);
    console.log('redoxfs-image: building vendored redoxfs-ar (missing after clean)...');
    // --no-default-features：跳过 fuser（FUSE 挂载依赖在 Windows 上无法编译），
    // ar 只需要 redoxfs 文件系统实现本体。
    run('rustup', ['run', toolchain, 'cargo', 'build', '--release', '--target', target,
        '--bin', 'redoxfs-ar', '--no-default-features', '--features', 'std',
        '--manifest-path', manifest]);
    return fs.existsSync(binary) ? binary : null;
}

function buildRoot(root, cli) {
    for (const entry of CONFIG.directories || []) {
        const output = path.join(root, ...entry.path.split('/').filter(Boolean));
        fs.mkdirSync(output, { recursive: true });
        fs.chmodSync(output, mode(entry.mode, 0o755));
    }
    // 构建期固定文件覆盖（镜像路径=宿主文件，多条用 ';' 分隔）。用于
    // 最小启动链等变体：例如把 /Config/system/service.conf 换成只含
    // tty+login 的版本，而不改 image_config.json 本体。
    const overrides = new Map();
    for (const part of (process.env.FORMA_FIXED_FILE_OVERRIDE || '').split(';')) {
        const idx = part.indexOf('=');
        if (idx > 0) overrides.set(part.slice(0, idx).trim(), part.slice(idx + 1).trim());
    }
    for (const entry of CONFIG.fixed_files || []) {
        const output = path.join(root, ...entry.path.split('/').filter(Boolean));
        fs.mkdirSync(path.dirname(output), { recursive: true });
        const host = overrides.get(entry.path);
        if (host) {
            const file = path.isAbsolute(host) ? host : path.resolve(ROOT, host);
            if (!fs.existsSync(file)) fail(`fixed file override missing: ${file}`);
            fs.writeFileSync(output, fs.readFileSync(file));
        } else {
            fs.writeFileSync(output, substitute(entry.content));
        }
        fs.chmodSync(output, mode(entry.mode, 0o644));
    }
    // data_dirs：整目录复制数据文件（目前是 /System/share/zoneinfo 的 TZif）。
    // 跳过符号链接（Windows 上不可移植），只装常规文件。
    for (const entry of CONFIG.data_dirs || []) {
        const srcDir = path.resolve(ROOT, entry.source_dir);
        if (!fs.existsSync(srcDir)) {
            if (entry.required) fail(`required data dir is missing: ${srcDir}`);
            console.warn(`redoxfs-image: skipping missing data dir ${srcDir}`);
            continue;
        }
        const targetBase = entry.target_dir || '/System/share';
        const perm = mode(entry.mode, 0o644);
        const walk = (rel) => {
            const dir = path.join(srcDir, rel);
            for (const name of fs.readdirSync(dir)) {
                const src = path.join(dir, name);
                const relPath = rel ? path.posix.join(rel.replace(/\\/g, '/'), name) : name;
                const st = fs.lstatSync(src);
                if (st.isSymbolicLink()) continue;
                if (st.isDirectory()) {
                    walk(relPath);
                    continue;
                }
                putFile(root, path.posix.join(targetBase, relPath), src, perm);
            }
        };
        walk('');
    }
    const sections = ['programs', 'tools', 'system_apps', 'libraries', 'kmods', 'user_drivers'];
    if (cli['include-tests']) sections.push('test_programs');
    for (const sectionName of sections) {
        const section = CONFIG[sectionName];
        if (!section) continue;
        for (const entry of section.list || []) {
            const name = entryName(entry);
            const required = typeof entry === 'object' && entry.required;
            const input = cli[name] ? path.resolve(ROOT, cli[name]) : source(entry, section);
            if (!input || !fs.existsSync(input)) {
                if (required) fail(`required ${sectionName} file is missing: ${name}`);
                console.warn(`redoxfs-image: skipping missing ${name}`);
                continue;
            }
            // tools 按来源拆分目录：uutils→coreutils，shadow→shadow，其余→tools。
            // programs 每个程序独占 /Apps/system/<name> 目录（fpm bundle root）。
            // system_apps 允许每个条目自带 target_dir（独立 app bundle 目录）。
            let targetDir = (typeof entry === 'object' && entry.target_dir) || section.target_dir;
            if (sectionName === 'programs') {
                targetDir = (typeof entry === 'object' && entry.target_dir)
                    || path.posix.join(section.target_dir, name);
            }
            if (sectionName === 'tools') {
                const buildTarget = (typeof entry === 'object' && entry.build_target)
                    || section.build_target;
                targetDir = buildTarget === 'uutils'
                    ? '/Apps/system/coreutils'
                    : buildTarget === 'shadow'
                        ? '/Apps/system/shadow'
                        : '/Apps/system/tools';
            }
            const destination = path.posix.join(targetDir, name);
            // Keep every uutils command as a regular file in the image. The
            // multicall binary dispatches from argv[0], so no filesystem alias
            // or host-side symlink support is required.
            // kmod 是裸二进制页（零重定位 ET_EXEC），永不带执行语义运行，
            // 统一 0644（libraries 同理）。
            const defaultMode = (sectionName === 'libraries' || sectionName === 'kmods') ? 0o644 : 0o755;
            putFile(root, destination, input, mode(section.mode, defaultMode));
        }
    }
    // kmod 清单：内核在挂载后按它选择盘上模块；与 ESP 上的清单同源。
    // 同时写 detached Ed25519 签名；内核只接受签名匹配的清单。
    const kmodManifest = path.join(root, 'System', 'drivers', 'kernel', 'kmods.manifest');
    fs.mkdirSync(path.dirname(kmodManifest), { recursive: true });
    const kmodText = KMOD_MANIFEST.text(ROOT, CONFIG);
    fs.writeFileSync(kmodManifest, kmodText);
    fs.chmodSync(kmodManifest, 0o644);
    const kmodSig = kmodManifest + '.sig';
    fs.writeFileSync(kmodSig, KMOD_MANIFEST.sign(kmodText, packageKey().privateKey));
    fs.chmodSync(kmodSig, 0o644);
    for (const copy of CONFIG.directory_copies || []) {
        const input = path.resolve(ROOT, copy.host_path);
        if (!fs.existsSync(input)) continue;
        const output = path.join(root, ...copy.target_path.split('/').filter(Boolean));
        fs.cpSync(input, output, { recursive: true });
    }
}

// ===== FPM 构建期 preinstalled 种子 =====
// 每个系统程序都是独立 system bundle：payload 位于 /Apps/system/<install_root>/
// 下，命令入口同目录。init 也按包登记（内核直接加载，不经 exec 门）。
// 对齐 fpm-core：Entry 字段同 registry.rs，manifest_hash = canonical(key 排序
// 紧凑 JSON) 的 sha256（同 archive.rs）。
const FPM_PREINSTALL_VERSION = '0.1.0';

// 全镜像的 system bundle 签名 manifest 收集器：最终写成单文件索引
// /Config/manifests/system.jsonl（每行一个 manifest）。每个 manifest 仍
// 独立签名、独立 epoch/撤销；索引只是传输容器。
const SYSTEM_MANIFEST_LINES = [];
/// 已 stage 的 bundle：{ payloadDir, manifest }。供构建期烘焙 registry.db。
const SYSTEM_MANIFESTS = [];

/// 写 payload 内的 manifest.json（完整性校验材料），并把同一份 manifest
/// 追加到索引收集器。
function stageSystemManifest(payloadDir, manifest) {
    const text = JSON.stringify(manifest, null, 2) + '\n';
    if (payloadDir) {
        fs.mkdirSync(payloadDir, { recursive: true });
        fs.writeFileSync(path.join(payloadDir, 'manifest.json'), text);
    }
    SYSTEM_MANIFEST_LINES.push(JSON.stringify(manifest));
    SYSTEM_MANIFESTS.push({ payloadDir, manifest });
}

function flushSystemManifests(root) {
    const dir = path.join(root, 'Config', 'manifests');
    fs.mkdirSync(dir, { recursive: true });
    const body = SYSTEM_MANIFEST_LINES.join('\n') + '\n';
    fs.writeFileSync(path.join(dir, 'system.jsonl'), body);
    console.log(`redoxfs-image: fpm system manifest index -> Config/manifests/system.jsonl (${SYSTEM_MANIFEST_LINES.length} bundle(s))`);
}

// 构建期烘焙 registry.db：启动不再依赖内核 install_system_index。
// Entry 编码与 shared/bundle codec 一致（v2）。
const FPM_FLAG_ENABLED = 1;
const FPM_FLAG_SYSTEM = 1 << 3;

function flushRegistry(root) {
    const entries = [];
    let nextId = 1;
    for (const { payloadDir, manifest } of SYSTEM_MANIFESTS) {
        if (!payloadDir || !manifest || manifest.type !== 'app') continue;
        const rel = path.relative(root, payloadDir).split(path.sep).join('/');
        const installPath = rel ? `/${rel}` : '/';
        const checksums = manifest.checksums || {};
        const files = [];
        for (const p of (manifest.files || [])) {
            const hex = String(checksums[p] || '').replace(/^sha256-/, '');
            if (hex.length !== 64) continue;
            const full = p.startsWith('/') ? path.join(root, ...p.split('/').filter(Boolean))
                : path.join(root, ...installPath.split('/').filter(Boolean), p);
            if (fs.existsSync(full)) {
                const actual = sha256Hex(fs.readFileSync(full));
                if (actual !== hex) {
                    console.warn(`redoxfs-image: WARN bundle ${manifest.id} file ${p} image hash != manifest`);
                }
            }
            files.push([p, Buffer.from(hex, 'hex')]);
        }
        const commands = [];
        for (const [name, cmd] of Object.entries(manifest.commands || {})) {
            if (!name || name === 'undefined' || !cmd || !cmd.entry) continue;
            commands.push({ name, entry_path: cmd.entry });
        }
        const hashHex = String((manifest.integrity && manifest.integrity.manifest_hash) || '')
            .replace(/^sha256-/, '');
        entries.push({
            id: nextId++,
            type: 0,
            name: manifest.name || manifest.id,
            bundle_id: manifest.id,
            version: manifest.version || '0.1.0',
            path: installPath,
            flags: FPM_FLAG_ENABLED | FPM_FLAG_SYSTEM,
            source_type: 0,
            min_kernel_abi: manifest.min_kernel_abi || 1,
            manifest_hash: Buffer.from(
                hashHex.length === 64 ? hashHex : '0'.repeat(64), 'hex'),
            files,
            commands,
        });
    }
    const cfgDir = path.join(root, 'Config', 'fpm');
    fs.mkdirSync(cfgDir, { recursive: true });
    fs.writeFileSync(path.join(cfgDir, 'registry.db'), buildFpmrFrame(entries, nextId));
    console.log(`redoxfs-image: fpm pre-baked registry -> Config/fpm/registry.db (${entries.length} entries)`);
}

function canonicalize(value) {
    if (Array.isArray(value)) return value.map(canonicalize);
    if (value && typeof value === 'object') {
        const out = {};
        for (const key of Object.keys(value).sort()) out[key] = canonicalize(value[key]);
        return out;
    }
    return value;
}
function sha256Hex(data) {
    return crypto.createHash('sha256').update(data).digest('hex');
}
// 按 install_root 分组：同一 target_dir 的程序同属一个 bundle
// （diskutils 的 mount/unmount/... 共用一个包；其余每个程序独占一包）。
// 目录规则必须与 buildRoot 完全一致，否则 manifest 指向不存在的文件。
function programGroups(root) {
    const groups = new Map();
    const add = (section, sectionName, entry) => {
        const name = entryName(entry);
        let targetDir = (typeof entry === 'object' && entry.target_dir) || section.target_dir;
        if (sectionName === 'programs') {
            targetDir = (typeof entry === 'object' && entry.target_dir)
                || path.posix.join(section.target_dir, name);
        }
        const installRoot = path.posix.basename(targetDir);
        // 只有落在 /Apps/system/<root> 下的程序才是 fpm bundle；
        // 其余（如内核态驱动目录）不是包。
        if (!targetDir.startsWith('/Apps/system/')) return;
        const host = path.join(root, ...targetDir.split('/').filter(Boolean), name);
        if (!fs.existsSync(host)) return;
        if (!groups.has(installRoot)) groups.set(installRoot, []);
        groups.get(installRoot).push({
            path: name,
            hash: sha256Hex(fs.readFileSync(host)),
            commandName: name,
            commandEntry: `${targetDir}/${name}`,
        });
    };
    for (const entry of CONFIG.programs?.list || []) add(CONFIG.programs, 'programs', entry);
    for (const entry of CONFIG.user_drivers?.list || []) add(CONFIG.user_drivers, 'user_drivers', entry);
    return groups;
}

function writeProgramBundles(root) {
    const groups = programGroups(root);
    // `service` 是 sysmgr 的多调用别名（argv[0] 派发），与 sysmgr 同目录同 inode。
    const sysmgrDir = path.join(root, 'Apps', 'system', 'sysmgr');
    const sysmgrHost = path.join(sysmgrDir, 'sysmgr');
    if (fs.existsSync(sysmgrHost)) {
        const alias = path.join(sysmgrDir, 'service');
        try {
            fs.linkSync(sysmgrHost, alias);
        } catch (_) {
            fs.copyFileSync(sysmgrHost, alias);
        }
        fs.chmodSync(alias, 0o755);
        const sysmgrGroup = groups.get('sysmgr');
        if (sysmgrGroup) {
            sysmgrGroup.push({
                path: 'service',
                hash: sha256Hex(fs.readFileSync(alias)),
                commandName: 'service',
                commandEntry: '/Apps/system/sysmgr/service',
            });
        }
    }
    for (const [installRoot, entries] of groups) {
        writeSystemBundle(root, {
            id: `com.forma.${installRoot}`,
            name: installRoot,
            installRoot,
            entries,
        });
    }
    console.log(`redoxfs-image: fpm program bundles staged (${groups.size})`);
}

// ===== system bundle：config / coreutils / shadow / ps / editor / testutils =====
// 构建期生成签名 manifest（写入 /Config/manifests/system.jsonl 与 payload 内
// manifest.json），由 init 在启动时调用 sys_bundle_install_system_index 幂等登记。
function bundleSign(manifest, entries) {
    const manifestHash = sha256Hex(JSON.stringify(canonicalize(manifest)));
    const parts = [Buffer.from(manifestHash, 'utf8')];
    const sorted = [...entries].sort((left, right) =>
        left.path < right.path ? -1 : left.path > right.path ? 1 : 0);
    for (const entry of sorted) {
        parts.push(Buffer.from(entry.path, 'utf8'));
        parts.push(Buffer.from([0]));
        parts.push(Buffer.from(entry.hash, 'hex'));
    }
    const signature = crypto.sign(
        null,
        Buffer.concat(parts),
        packageKey().privateKey,
    ).toString('hex');
    manifest.integrity = { manifest_hash: manifestHash, files: manifest.files.slice() };
    manifest.signature = { key_id: PACKAGE_KEY_ID, epoch: 1, sig: signature };
}

function writeSystemBundle(root, { id, name, installRoot, entries, permissions, privileged }) {
    if (entries.length === 0) return;
    const files = entries.map(entry => entry.path).sort();
    const checksums = {};
    const commands = {};
    for (const entry of entries) {
        checksums[entry.path] = `sha256-${entry.hash}`;
        commands[entry.commandName] = { entry: entry.commandEntry };
    }
    const manifest = {
        id,
        name,
        type: 'app',
        system: true,
        version: FPM_PREINSTALL_VERSION,
        arch: 'x86_64',
        min_kernel_abi: 1,
        permission_schema: 1,
        install_root: installRoot,
        commands,
        files,
        checksums,
        permissions: permissions || ['fs:read:/', 'fs:write:/'],
        ...(privileged ? { privileged: true } : {}),
        source: { type: 'preinstalled', url: '' },
    };
    bundleSign(manifest, entries);
    stageSystemManifest(path.join(root, 'Apps', 'system', installRoot), manifest);
    console.log(`redoxfs-image: fpm system bundle ${id} -> ${entries.length} file(s)`);
}

function directoryBundleEntries(root, relativeDir, commandBase) {
    const absolute = path.join(root, ...relativeDir.split('/').filter(Boolean));
    if (!fs.existsSync(absolute)) return [];
    return fs.readdirSync(absolute, { withFileTypes: true })
        .filter(entry => entry.isFile())
        .map(entry => entry.name)
        .sort()
        .map(name => ({
            path: name,
            hash: sha256Hex(fs.readFileSync(path.join(absolute, name))),
            commandName: name,
            commandEntry: `${commandBase}/${name}`,
        }));
}

function writeSystemBundles(root) {
    // config：独立的 system bundle，命令直接暴露为 `config`（独立 payload 目录）。
    {
        const host = path.join(root, 'Apps', 'system', 'config', 'config');
        if (fs.existsSync(host)) {
            writeSystemBundle(root, {
                id: 'com.forma.config',
                name: 'config',
                installRoot: 'config',
                entries: [{
                    path: 'config',
                    hash: sha256Hex(fs.readFileSync(host)),
                    commandName: 'config',
                    commandEntry: '/Apps/system/config/config',
                }],
                permissions: [
                    'fs:read:/Config',
                    'fs:write:/Config/system',
                    // 工具配置（0009）：账号、fpm 源/槽位、设备绑定表。
                    'fs:write:/Config/accounts',
                    'fs:write:/Config/fpm',
                    'fs:write:/State/devmgr',
                    'fs:read:/Home/$SELF/.config',
                    'fs:write:/Home/$SELF/.config',
                ],
                privileged: true,
            });
        }
    }
    // coreutils：/Apps/system/coreutils 下的全部工具。
    writeSystemBundle(root, {
        id: 'com.forma.coreutils',
        name: 'coreutils',
        installRoot: 'coreutils',
        entries: directoryBundleEntries(root, 'Apps/system/coreutils', '/Apps/system/coreutils'),
    });
    // shadow-utils：crates.io 项目名 shadow，独立包。
    writeSystemBundle(root, {
        id: 'com.forma.shadow',
        name: 'shadow',
        installRoot: 'shadow',
        entries: directoryBundleEntries(root, 'Apps/system/shadow', '/Apps/system/shadow'),
    });
    // ps / editor 各自成包（二进制仍在 /Apps/system/tools，绝对登记）。
    for (const name of ['ps', 'editor']) {
        const host = path.join(root, 'Apps', 'system', 'tools', name);
        if (!fs.existsSync(host)) continue;
        writeSystemBundle(root, {
            id: `com.forma.${name}`,
            name,
            installRoot: name,
            entries: [{
                path: `/Apps/system/tools/${name}`,
                hash: sha256Hex(fs.readFileSync(host)),
                commandName: name,
                commandEntry: `/Apps/system/tools/${name}`,
            }],
        });
    }
    // testutils：仅测试镜像存在。
    writeSystemBundle(root, {
        id: 'com.forma.testutils',
        name: 'testutils',
        installRoot: 'tests',
        entries: directoryBundleEntries(root, 'Apps/system/tests', '/Apps/system/tests'),
    });
}

// ===== FPMR 二进制帧编码（严格对齐 kernel/src/fpm/codec.rs）=====
function hexToBytes(hex) {
    const out = Buffer.alloc(hex.length / 2);
    for (let i = 0; i < out.length; i++) {
        out[i] = parseInt(hex.substr(i * 2, 2), 16);
    }
    return out;
}

// 小端写入的累积缓冲。
class Le {
    constructor() { this.parts = []; }
    u8(v) { const b = Buffer.alloc(1); b.writeUInt8(v >>> 0, 0); this.parts.push(b); }
    u16(v) { const b = Buffer.alloc(2); b.writeUInt16LE(v >>> 0, 0); this.parts.push(b); }
    u32(v) { const b = Buffer.alloc(4); b.writeUInt32LE(v >>> 0, 0); this.parts.push(b); }
    u64(v) { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(v), 0); this.parts.push(b); }
    raw(b) { this.parts.push(Buffer.from(b)); }
    lenBytes(b) { this.u32(b.length); this.raw(b); }
    buffer() { return Buffer.concat(this.parts); }
}

function encodeFpmrEntry(e) {
    const w = new Le();
    w.u32(e.id);
    w.u8(e.type);
    // name 固定 64 字节（NAME_LEN），截断后补零。
    const nameBuf = Buffer.alloc(64);
    nameBuf.write(e.name, 0, 64, 'utf8');
    w.raw(nameBuf);
    w.lenBytes(Buffer.from(e.bundle_id, 'utf8'));
    const [maj, min, pat] = e.version.split('.').map(n => parseInt(n, 10) || 0);
    w.u16(maj); w.u16(min); w.u16(pat);
    w.lenBytes(Buffer.from(e.path, 'utf8'));
    w.u32(e.flags);
    w.u32(0); // dep_count
    w.u32(0); // process_refcount
    w.u8(e.source_type);
    w.u16(e.min_kernel_abi);
    // policy：capabilities u64 + 空 raw_rules + default_deny。
    w.u64(0);
    w.u32(0);
    w.u8(0);
    w.raw(e.manifest_hash); // 32 字节 manifest_hash
    w.u32(e.files ? e.files.length : 0); // files count
    for (const [path, hash] of e.files || []) {
        w.lenBytes(Buffer.from(path, 'utf8'));
        w.raw(hash);
    }
    w.u32(0); // resolved runtime ids count
    w.u32(e.commands ? e.commands.length : 0);
    for (const c of e.commands || []) {
        const cmdName = Buffer.alloc(64);
        cmdName.write(c.name, 0, 64, 'utf8');
        w.raw(cmdName);
        w.lenBytes(Buffer.from(c.entry_path, 'utf8'));
        w.u8(0); // entry_object_id: None
        w.u8(0); // entry_parent: None
        w.u8(0); // policy: None（继承 bundle policy）
    }
    return w.buffer();
}

function buildFpmrFrame(entries, nextId) {
    const payload = new Le();
    payload.u32(nextId);
    payload.u32(entries.length); // count
    payload.u32(entries.length); // entry_count
    for (const e of entries) payload.raw(encodeFpmrEntry(e));
    // active 映射（仅 app）：bundle_id → 实例 id。
    const active = entries.filter(e => e.type === 0);
    payload.u32(active.length);
    for (const e of active) {
        payload.lenBytes(Buffer.from(e.bundle_id, 'utf8'));
        payload.u32(e.id);
    }
    // key epoch 水位（种子为空）。
    payload.u32(0);
    const payloadBuf = payload.buffer();

    const head = new Le();
    head.raw(Buffer.from('FPMR', 'ascii'));
    head.u16(2); // schema v2
    head.u64(0); // sequence
    head.u32(payloadBuf.length);
    const headBuf = head.buffer();

    const digest = crypto.createHash('sha256').update(Buffer.concat([headBuf, payloadBuf])).digest();
    return Buffer.concat([headBuf, payloadBuf, digest]);
}

// ===== fpm 信任根种子（/Config/fpm/trust/trust.json）=====
// dynlinker 启动时从这里读取 role=runtime 的公钥验签 generation/closure，
// 不再内嵌硬编码信任根。公钥是公开信息，无论是否提供缓存私钥都写入，
// 保证信任根在任何构建下可达；后续可经 `fpm system trust` 管理轮换/撤销。
function writeFpmTrust(root) {
    const trustDir = path.join(root, 'Config', 'fpm', 'trust');
    fs.mkdirSync(trustDir, { recursive: true });
    const keys = [
        {
            key_id: 'forma-runtime',
            public_key: TRUSTED_CACHE_PUBLIC_KEY,
            epoch: 1,
            role: 'runtime',
        },
    ];
    const pkg = packageKey();
    keys.push({
        key_id: PACKAGE_KEY_ID,
        public_key: pkg.publicKeyHex,
        epoch: 1,
        role: 'package',
    });
    const store = { root: null, keys, revoked: [] };
    fs.writeFileSync(path.join(trustDir, 'trust.json'), JSON.stringify(store, null, 2) + '\n');
    // 初始撤销快照（离线设备不知道远程最新撤销；由 fpm refresh 更新）。
    const revocations = {
        repository_id: 'local',
        generation: 0,
        expires_at: '9999-12-31T23:59:59Z',
        keys: [],
        packages: [],
    };
    fs.writeFileSync(
        path.join(trustDir, '..', 'revocation.snapshot'),
        JSON.stringify(revocations, null, 2) + '\n',
    );
    console.log(
        'redoxfs-image: fpm trust seed (runtime + package keys + revocation.snapshot) -> Config/fpm/trust/trust.json',
    );
}

// ===== 离线本地源（/Config/fpm/pkgcache）=====
// 构建期生成一个合法且已签名的 .fap（ustar tar）与 sources.conf，使设备内可
// 离线 `fpm install org.forma.hello` 跑通本地源解析→内核验签→stage→commit。
// 正式 rootfs 不创建 /Packages。
function ustarHeader(name, size, mode) {
    const h = Buffer.alloc(512);
    h.write(name.slice(0, 100), 0, 100, 'utf8');
    h.write(('0000' + mode.toString(8)).slice(-7) + '\0', 100, 8);
    h.write('0000000\0', 108, 8);
    h.write('0000000\0', 116, 8);
    h.write(size.toString(8).padStart(11, '0') + '\0', 124, 12);
    h.write('00000000000\0', 136, 12);
    for (let i = 148; i < 156; i++) h[i] = 0x20;
    h[156] = 0x30; // typeflag '0' regular file
    h.write('ustar\0', 257, 6);
    h.write('00', 263, 2);
    h.write('root', 265, 32);
    h.write('root', 297, 32);
    h.write('0000000\0', 329, 8);
    h.write('0000000\0', 337, 8);
    let checksum = 0;
    for (let i = 0; i < 512; i++) checksum += h[i];
    h.write(checksum.toString(8).padStart(6, '0') + '\0 ', 148, 8);
    return h;
}
function buildUstar(files) {
    const parts = [];
    for (const f of files) {
        parts.push(ustarHeader(f.name, f.data.length, f.mode || 0o644));
        parts.push(f.data);
        const pad = (512 - (f.data.length % 512)) % 512;
        if (pad) parts.push(Buffer.alloc(pad));
    }
    parts.push(Buffer.alloc(1024));
    return Buffer.concat(parts);
}
function writeLocalSource(root) {
    // payload 复用一个真实 ELF（vol），作为包内 bin/hello。
    const payloadSrc = path.join(root, 'Apps', 'system', 'diskutils', 'vol');
    if (!fs.existsSync(payloadSrc)) return;
    const payload = fs.readFileSync(payloadSrc);
    const manifest = {
        id: 'org.forma.hello',
        name: 'Forma Hello',
        type: 'app',
        system: false,
        version: '1.0.0',
        arch: 'x86_64',
        min_kernel_abi: 1,
        permission_schema: 1,
        entry: 'bin/hello',
        files: ['bin/hello'],
        checksums: { 'bin/hello': 'sha256-' + sha256Hex(payload) },
        permissions: ['fs:read:/'],
        source: { type: 'local', url: '' },
    };
    // 签名载荷：manifest_hash(hex 文本) || path || 0 || sha256(file bytes)。
    const manifestHash = sha256Hex(JSON.stringify(canonicalize(manifest)));
    const signaturePayload = Buffer.concat([
        Buffer.from(manifestHash, 'utf8'),
        Buffer.from('bin/hello', 'utf8'),
        Buffer.from([0]),
        Buffer.from(sha256Hex(payload), 'hex'),
    ]);
    const signingKey = packageKey();
    const signature = crypto.sign(null, signaturePayload, signingKey.privateKey).toString('hex');
    // fpm-core 的 integrity.manifest_hash 使用裸 hex（archive::manifest_hash）。
    manifest.integrity = { manifest_hash: manifestHash, files: ['bin/hello'] };
    manifest.signature = { key_id: PACKAGE_KEY_ID, epoch: 1, sig: signature };

    const manifestBytes = Buffer.from(JSON.stringify(manifest, null, 2) + '\n');
    const fap = buildUstar([
        { name: 'manifest.json', data: manifestBytes, mode: 0o644 },
        { name: 'bin/hello', data: payload, mode: 0o755 },
    ]);
    const pkgDir = path.join(root, 'Config', 'fpm', 'pkgcache');
    fs.mkdirSync(pkgDir, { recursive: true });
    fs.writeFileSync(path.join(pkgDir, 'hello.fap'), fap);
    console.log(
        `redoxfs-image: hello.fap ${fap.length} bytes (bin/hello ${payload.length}, sha256-${sha256Hex(payload)})`,
    );

    // 未签名包：仅用于验证内核 prepare 拒绝未签名安装（不进入正常源索引选择）。
    const unsigned = JSON.parse(JSON.stringify(manifest));
    delete unsigned.integrity;
    delete unsigned.signature;
    unsigned.id = 'org.forma.unsigned';
    unsigned.name = 'Forma Unsigned';
    fs.writeFileSync(
        path.join(pkgDir, 'unsigned.fap'),
        buildUstar([
            { name: 'manifest.json', data: Buffer.from(JSON.stringify(unsigned, null, 2) + '\n'), mode: 0o644 },
            { name: 'bin/hello', data: payload, mode: 0o755 },
        ]),
    );

    const conf =
        '[source "local-packages"]\n' +
        'type = local\n' +
        'path = /Config/fpm/pkgcache\n' +
        'priority = 100\n' +
        'channel = stable\n' +
        'arch = x86_64\n' +
        'enabled = true\n\n';
    fs.mkdirSync(path.join(root, 'Config', 'fpm'), { recursive: true });
    fs.writeFileSync(path.join(root, 'Config', 'fpm', 'sources.conf'), conf);
    console.log(
        'redoxfs-image: fpm local source -> Config/fpm/pkgcache/hello.fap + sources.conf',
    );
}

// 测试用常驻 bundle：payload 复用 fpm-ki4（`w` 模式常驻，供 PendingUninstall 用例）。
function writeTestBundle(root) {
    const payloadSrc = path.join(root, 'Apps', 'system', 'tests', 'fpm-ki4');
    if (!fs.existsSync(payloadSrc)) return;
    const payload = fs.readFileSync(payloadSrc);
    const manifest = {
        id: 'a.k',
        name: 'K',
        type: 'app',
        system: false,
        version: '1.0.0',
        arch: 'x86_64',
        min_kernel_abi: 1,
        permission_schema: 1,
        entry: 'bin/k',
        files: ['bin/k'],
        checksums: { 'bin/k': 'sha256-' + sha256Hex(payload) },
        permissions: ['fs:read:/'],
        source: { type: 'local', url: '' },
    };
    const manifestHash = sha256Hex(JSON.stringify(canonicalize(manifest)));
    const signaturePayload = Buffer.concat([
        Buffer.from(manifestHash, 'utf8'),
        Buffer.from('bin/k', 'utf8'),
        Buffer.from([0]),
        Buffer.from(sha256Hex(payload), 'hex'),
    ]);
    const signingKey = packageKey();
    manifest.integrity = { manifest_hash: manifestHash, files: ['bin/k'] };
    manifest.signature = {
        key_id: PACKAGE_KEY_ID,
        epoch: 1,
        sig: crypto.sign(null, signaturePayload, signingKey.privateKey).toString('hex'),
    };
    const pkgDir = path.join(root, 'Config', 'fpm', 'pkgcache');
    fs.mkdirSync(pkgDir, { recursive: true });
    fs.writeFileSync(
        path.join(pkgDir, 'ki4.fap'),
        buildUstar([
            { name: 'manifest.json', data: Buffer.from(JSON.stringify(manifest, null, 2) + '\n'), mode: 0o644 },
            { name: 'bin/k', data: payload, mode: 0o755 },
        ]),
    );
    console.log('redoxfs-image: fpm pending-uninstall test package -> Config/fpm/pkgcache/ki4.fap');
}

// FormaOS 权限清单:Windows 宿主文件系统无法表达执行位与属主,镜像
// 内 DAC 元数据由 redoxfs-ar 按 FORMA_PERMFIX_MANIFEST 清单落盘。
// 规则与 userspace/services/init 的 fixup_image_permissions 严格一致
// (sudo/su setuid、用户家目录 0700+属主、/State/temp sticky);init
// 侧保留 stat-first 校验兜底——清单漏项首启仍会被修,只是付单笔事务。
// 效果:首启 chmod/chown 同步写事务归零(2026-10-10 启动耗时治理)。
function writePermfixManifest(root) {
    // 同一路径可能被多个 walk 覆盖（例如 bundle 目录里同时有程序和
    // manifest.json），用 Map 去重，后者覆盖前者。
    const entries = new Map();
    const add = (p, mode, uid = 0, gid = 0) => {
        const key = p.replace(/^\//, '');
        entries.set(key, `${key}\t${mode.toString(8)}\t${uid}\t${gid}`);
    };
    const walkFiles = (dir, fileMode, special = {}) => {
        try {
            for (const e of fs.readdirSync(path.join(root, dir), { withFileTypes: true })) {
                if (e.isFile()) {
                    // bundle 完整性材料是数据文件，不能带执行位。
                    add(`${dir}/${e.name}`, e.name === 'manifest.json' ? 0o644 : (special[e.name] ?? fileMode));
                }
            }
        } catch { /* 目录不存在(镜像配置变化)时无操作 */ }
    };
    const setuid = { sudo: 0o4755, su: 0o4755 };
    // 每个程序在自己的 /Apps/system/<name> bundle 目录里。
    const programDirs = new Set();
    for (const [section, isPrograms] of [[CONFIG.programs, true], [CONFIG.user_drivers, false]]) {
        for (const entry of section?.list || []) {
            const name = entryName(entry);
            programDirs.add((typeof entry === 'object' && entry.target_dir)
                || (isPrograms ? path.posix.join(section.target_dir, name) : section.target_dir));
        }
    }
    for (const dir of programDirs) walkFiles(dir, 0o755, setuid);
    // 用户态驱动可执行（usbdrv 等经 service.conf 以绝对路径启动）；
    // .kmod 是数据文件（装载器读页映射），恒 0644。
    walkFiles('/System/drivers/user', 0o755);
    walkFiles('/System/drivers/kernel', 0o644);
    walkFiles('/Apps/system/coreutils', 0o755, setuid);
    walkFiles('/Apps/system/shadow', 0o755, setuid);
    walkFiles('/Apps/system/tools', 0o755, setuid);
    walkFiles('/Apps/system/config', 0o755);
    walkFiles('/Apps/system/tests', 0o755);
    walkFiles('/System/lib', 0o644);
    walkFiles('/Config/system', 0o644);
    // 账号敏感文件 0400 与 fixup_image_permissions 同规(漏项会在
    // 标记烘焙后永不修复——清单必须全量)。
    walkFiles('/Config/accounts', 0o644, { shadow: 0o400, gshadow: 0o400 });
    add('/Home/user1', 0o700, 1000, 1000);
    add('/Home/root', 0o700);
    add('/State/temp', 0o1777);
    // 每个已 stage 的 bundle 目录都含 manifest.json（数据文件，0644）。
    // ps/editor 的 payload 目录只有 manifest.json，也必须覆盖。
    for (const { payloadDir } of SYSTEM_MANIFESTS) {
        if (!payloadDir) continue;
        const rel = path.relative(root, payloadDir).split(path.sep).join('/');
        add(`${rel}/manifest.json`, 0o644);
    }
    const lines = [...entries.values()];
    const file = path.join(TEMP, 'permfix-manifest');
    fs.writeFileSync(file, lines.join('\n') + '\n');
    console.log(`redoxfs-image: permfix manifest (${lines.length} entries) -> ${file}`);
    return file;
}

// TEMP 卫生:每次打包漏一个 ~200MB 的 .redoxfs-image-<pid> 目录
// (rootfs.redox + staging root),历史上从不清理(2026-10-10 实测已积
// 8 个 ≈1.6GB)。两个动作:
//   1. exit 钩子兜底:无论 fail() 抛出还是正常结束,本 pid 的 TEMP 必删
//   2. 开头清扫:>1h 的陈旧残留(崩溃/强杀遗留);不碰新目录以防并发打包
function sweepStaleTempDirs() {
    try {
        for (const name of fs.readdirSync(BOOT)) {
            if (!name.startsWith('.redoxfs-image-')) continue;
            try {
                const dir = path.join(BOOT, name);
                if (fs.statSync(dir).mtimeMs < Date.now() - 3600e3) {
                    fs.rmSync(dir, { recursive: true, force: true });
                    console.log(`redoxfs-image: swept stale ${name}`);
                }
            } catch { /* 单目录清扫失败不阻断打包 */ }
        }
    } catch { /* BOOT 不可读时无操作 */ }
}

function main() {
    const argv = process.argv.slice(2);
    const cli = {};
    let output = path.join(ROOT, 'disk.img');
    for (let i = 0; i < argv.length; i++) {
        if (argv[i] === '-o' || argv[i] === '--output') output = path.resolve(ROOT, argv[++i]);
        else if (argv[i].startsWith('--')) cli[argv[i].slice(2)] = argv[i + 1];
    }

    fs.rmSync(TEMP, { recursive: true, force: true });
    sweepStaleTempDirs();
    const root = path.join(TEMP, 'root');
    const partition = path.join(TEMP, 'rootfs.redox');
    fs.mkdirSync(root, { recursive: true });
    buildRoot(root, cli);
    writeProgramBundles(root);
    writeFpmTrust(root);
    writeSystemBundles(root);
    flushSystemManifests(root);
    flushRegistry(root);
    writeLocalSource(root);
    writeTestBundle(root);
    writeSystemCache(root);
    // 必须在 run(ar, ...) 之前设置:redoxfs-ar 启动时读取该环境变量。
    process.env.FORMA_PERMFIX_MANIFEST = writePermfixManifest(root);
    // 打包期烘焙 .permfix 标记(与清单同源生成):dev 流程每次重建
    // disk.img,运行期标记永远不落盘,fixup 每启都付全量 stat 扫描
    // (2026-10-16 实测 ~6s)。标记在清单已覆盖 fixup 全量语义后烘焙,
    // 首启 fixup 单 stat 命中即返回。
    fs.mkdirSync(path.join(root, 'State'), { recursive: true });
    fs.writeFileSync(path.join(root, 'State/.permfix'), 'ok');

    const ar = resolveHostTool('redoxfs-ar', 'REDOXFS_AR')
        || vendoredArchiver();
    if (!ar) fail('missing redoxfs-ar; install the host tool, or set REDOXFS_AR/REDOXFS_DIR');

    // The root disk contains only RedoxFS. Firmware boot files are packaged
    // separately on the ESP by the UEFI build step.
    // 分区尾区留出块级快照 CoW 日志(64 MiB,内核 blkcache 使用),
    // redoxfs 分区文件相应缩小——内核 FormaDisk::size 报告同一缩减值,
    // 二者必须一致(此处与内核 SNAP_LOG_BYTES 常量各 64 MiB)。
    const snapLogBytes = 64 * 1024 * 1024;
    const partitionBytes = DISK_BYTES - ROOT_LBA * SECTOR - snapLogBytes;
    if (partitionBytes <= 0) fail('disk too small for snapshot log');
    fs.writeFileSync(output, Buffer.alloc(DISK_BYTES));
    fs.writeFileSync(partition, Buffer.alloc(partitionBytes));
    run(ar, [partition, root]);
    const data = fs.readFileSync(partition);
    if (data.length > DISK_BYTES - ROOT_LBA * SECTOR) fail('RedoxFS root partition exceeds disk capacity');
    const fd = fs.openSync(output, 'r+');
    fs.writeSync(fd, data, 0, data.length, ROOT_LBA * SECTOR);
    writeGpt(fd, DISK_BYTES / SECTOR, ROOT_LBA, partitionBytes / SECTOR);
    fs.closeSync(fd);
    console.log(`==> RedoxFS root written at LBA ${ROOT_LBA} (GPT): ${output}`);
    // 成功路径也要回收 TEMP(历史每轮成功打包漏 ~200MB,见 sweepStaleTempDirs 注释)。
    fs.rmSync(TEMP, { recursive: true, force: true });
}

// ---- GPT(保护 MBR + 主头 + 分区项 + 备份头)----------------------------
// 内核 ahci::parse_root_gpt() 从该表解析根分区起始 LBA;不再依赖硬编码。
// CRC32(多项式 0xEDB88320,标准 zlib 表)。
const CRC_TABLE = (() => {
    const t = new Uint32Array(256);
    for (let n = 0; n < 256; n++) {
        let c = n;
        for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
        t[n] = c >>> 0;
    }
    return t;
})();
function crc32(buf) {
    let c = 0xffffffff;
    for (const b of buf) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
}
// GUID 混合端序编码(前 3 字段小端,后 2 大端)
function guidBytes(str) {
    const p = str.split('-');
    const le = (h) => Buffer.from(h.match(/../g).reverse().join(''), 'hex');
    return Buffer.concat([
        le(p[0]), le(p[1]), le(p[2]),
        Buffer.from(p[3] + p[4], 'hex'),
    ]);
}
const GPT_BASIC_DATA = guidBytes('EBD0A0A2-B9E5-4433-87C0-68B6B72699C7');

function writeGpt(fd, diskSectors, rootLba, partitionSectors) {
    const SECT = SECTOR;
    const entrySectors = 32; // 128 项 × 128B
    // LBA 0 留空:我们不用 MBR(无保护 MBR),纯 GPT。
    // —— 主头(LBA 1)——
    const hdr = Buffer.alloc(SECT);
    hdr.write('EFI PART', 0, 'ascii');
    hdr.writeUInt32LE(0x00010000, 8); // revision 1.0
    hdr.writeUInt32LE(92, 12); // header size
    hdr.writeUInt32LE(0, 16); // CRC 占位
    hdr.writeUInt32LE(0, 20); // reserved
    hdr.writeBigUInt64LE(1n, 24); // current LBA
    hdr.writeBigUInt64LE(BigInt(diskSectors - 1), 32); // backup LBA
    hdr.writeBigUInt64LE(BigInt(2 + entrySectors), 40); // first usable
    hdr.writeBigUInt64LE(BigInt(diskSectors - 1 - entrySectors), 48); // last usable
    crypto.randomFillSync(hdr.subarray(56, 72)); // disk GUID
    hdr.writeBigUInt64LE(2n, 72); // partition entries LBA
    hdr.writeUInt32LE(128, 80); // entry count
    hdr.writeUInt32LE(128, 84); // entry size
    // —— 分区项(LBA 2..)——
    const ents = Buffer.alloc(entrySectors * SECT);
    GPT_BASIC_DATA.copy(ents, 0);
    crypto.randomFillSync(ents.subarray(16, 32)); // unique GUID
    ents.writeBigUInt64LE(BigInt(rootLba), 32); // first LBA
    ents.writeBigUInt64LE(BigInt(rootLba + partitionSectors - 1), 40); // last LBA
    ents.writeBigUInt64LE(0n, 48); // attributes
    ents.write('F.o.r.m.a.O.S', 56, 'utf16le'); // name
    hdr.writeUInt32LE(crc32(ents), 88);
    hdr.writeUInt32LE(crc32(hdr.subarray(0, 92)), 16);
    // —— 备份头(最后 LBA)+ 备份项 ——
    const bhdr = Buffer.from(hdr);
    bhdr.writeBigUInt64LE(BigInt(diskSectors - 1), 24);
    bhdr.writeBigUInt64LE(1n, 32);
    bhdr.writeUInt32LE(0, 16); // spec:计算 CRC 前 CRC 字段须清零
    bhdr.writeUInt32LE(crc32(bhdr.subarray(0, 92)), 16);
    fs.writeSync(fd, hdr, 0, SECT, 1 * SECT);
    fs.writeSync(fd, ents, 0, ents.length, 2 * SECT);
    fs.writeSync(fd, bhdr, 0, SECT, (diskSectors - 1) * SECT);
    fs.writeSync(fd, ents, 0, ents.length, (diskSectors - 1 - entrySectors) * SECT);
}

if (require.main === module) {
  try {
    main();
  } catch (error) {
    // 打完整堆栈:曾因只打 message 无法定位 BigInt 混算崩溃点
    console.error(error.stack || error.message);
    fs.rmSync(TEMP, { recursive: true, force: true });
    process.exitCode = 1;
  }
}

module.exports = { buildFpmrFrame, hexToBytes, Le, encodeFpmrEntry };
