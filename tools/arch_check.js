#!/usr/bin/env node
// tools/arch_check.js — 架构边界检查器
//
// 把 docs/architecture/MODULE-TREE.md 的"功能归属"规则变成可执行检查。
// 只读仓库文件，不构建、不接触 disk.img / rootfs。
//
// 用法：
//   node tools/arch_check.js              检查（CI / build.js test 调用）
//   node tools/arch_check.js --update     收紧基线（修好违规后运行）
//   node tools/arch_check.js --dump-mods  打印 kernel/src/main.rs 的顶层 mod
//
// 规则：
//   R1 kernel-mod-allowlist  内核顶层模块必须在 docs/architecture/kernel-modules.txt 内
//   R2 rootfs-frozen         根目录布局冻结，禁止 FHS（/usr /etc /var ...）与新增顶层目录
//   R3 log-single-channel    serial_line/serial_hex_line 只减不增（diag 是唯一出口）
//   R4 autostart-single      AUTOSTART 只减不增（唯一 owner 是 packages/fpm）
//   R5 syscall-abi-unique    SYS_* 编号与名字不得重复
//
// 退出码：0 通过；1 有新增违规。

'use strict';
const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const KERNEL_SRC = path.join(ROOT, 'kernel', 'src');
const MAIN_RS = path.join(KERNEL_SRC, 'main.rs');
const MOD_ALLOW = path.join(ROOT, 'docs', 'architecture', 'kernel-modules.txt');
const ROOTFS_ALLOW = path.join(ROOT, 'docs', 'architecture', 'rootfs-layout.txt');
const REMOVABILITY = path.join(ROOT, 'docs', 'architecture', 'REMOVABILITY.md');
const BASELINE_PATH = path.join(ROOT, 'tools', 'arch_baseline.json');
const IMAGE_CONFIG = path.join(ROOT, 'boot', 'image', 'image_config.json');
const ABI_RS = path.join(ROOT, 'shared', 'abi', 'src', 'lib.rs');

const args = new Set(process.argv.slice(2));
const UPDATE = args.has('--update');
const DUMP_MODS = args.has('--dump-mods');

// ---------------------------------------------------------------------------
// 工具
// ---------------------------------------------------------------------------
function read(file) {
    return fs.readFileSync(file, 'utf8');
}

function walk(dir, out = []) {
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
        if (ent.name === 'target' || ent.name === 'node_modules' || ent.name.startsWith('.')) continue;
        const full = path.join(dir, ent.name);
        if (ent.isDirectory()) walk(full, out);
        else if (ent.isFile()) out.push(full);
    }
    return out;
}

function rel(file) {
    return path.relative(ROOT, file).split(path.sep).join('/');
}

function readLines(file) {
    return read(file).split(/\r?\n/);
}

function readList(file, { lower = false } = {}) {
    if (!fs.existsSync(file)) return [];
    return readLines(file)
        .map(line => line.trim())
        .filter(line => line && !line.startsWith('#'))
        .map(line => (lower ? line.toLowerCase() : line));
}

function countMatches(file, regex) {
    const text = read(file);
    const m = text.match(regex);
    return m ? m.length : 0;
}

function loadBaseline() {
    if (!fs.existsSync(BASELINE_PATH)) return { version: 1, log: {}, autostart: {} };
    try {
        const b = JSON.parse(read(BASELINE_PATH));
        b.log ||= {};
        b.autostart ||= {};
        return b;
    } catch (e) {
        throw new Error(`${rel(BASELINE_PATH)}: invalid JSON: ${e.message}`);
    }
}

const failures = []; // 由 runChecks() 重置

// ---------------------------------------------------------------------------
// R1 内核模块白名单
// ---------------------------------------------------------------------------
function checkKernelModules() {
    const mods = [...read(MAIN_RS).matchAll(/^\s*(?:pub\s+)?mod\s+(\w+)\s*;/gm)].map(m => m[1]);
    if (DUMP_MODS) {
        process.stdout.write(mods.join('\n') + '\n');
        return;
    }
    const allowed = new Set(readList(MOD_ALLOW));
    if (allowed.size === 0) {
        fail('R1', rel(MOD_ALLOW), '白名单为空或文件缺失');
        return;
    }
    for (const mod of mods) {
        if (!allowed.has(mod)) {
            fail('R1', rel(MAIN_RS), `新增内核模块 '${mod}' 未登记。先更新 docs/architecture/kernel-modules.txt 并说明归属。`);
        }
    }
    for (const mod of allowed) {
        if (!mods.includes(mod)) {
            fail('R1', rel(MOD_ALLOW), `白名单中的 '${mod}' 已不在 main.rs；请删除该行（基线只减不增）。`);
        }
    }
}

// ---------------------------------------------------------------------------
// R2 rootfs 布局冻结（非 FHS）
// ---------------------------------------------------------------------------
// 注意：FormaOS 用 /Home（大写），与 FHS 的 /home 不同，故不在此列。
const FHS_TOP = new Set([
    'usr', 'etc', 'var', 'bin', 'sbin', 'lib', 'lib64', 'opt',
    'root', 'mnt', 'media', 'srv', 'boot', 'tmp',
]);

function checkRootfsLayout() {
    const approved = new Set(readList(ROOTFS_ALLOW).map(p => p.replace(/^\/+/, '')));
    if (approved.size === 0) {
        fail('R2', rel(ROOTFS_ALLOW), '冻结布局清单为空或文件缺失');
        return;
    }
    let cfg;
    try {
        cfg = JSON.parse(read(IMAGE_CONFIG));
    } catch (e) {
        fail('R2', rel(IMAGE_CONFIG), `无法解析: ${e.message}`);
        return;
    }
    const paths = []
        .concat((cfg.directories || []).map(d => d.path))
        .concat((cfg.fixed_files || []).map(f => f.path));
    const seen = new Set();
    for (const p of paths) {
        if (!p || !p.startsWith('/')) continue;
        const top = p.replace(/^\/+/, '').split('/')[0];
        if (!top) continue;
        if (FHS_TOP.has(top.toLowerCase())) {
            fail('R2', rel(IMAGE_CONFIG), `出现 FHS 目录 '/${top}'；FormaOS 使用 /System /State /Config /Apps /Home /Runtimes /Volumes。`);
        }
        if (!approved.has(top)) {
            fail('R2', rel(IMAGE_CONFIG), `新增顶层目录 '/${top}'。rootfs 布局已冻结；如确需变更，先改 docs/architecture/rootfs-layout.txt 并附 ADR。`);
        }
        seen.add(top);
    }
    if (seen.size === 0) {
        fail('R2', rel(IMAGE_CONFIG), '未读取到任何目录条目');
    }
}

// ---------------------------------------------------------------------------
// R3/R4 只减不增的基线（按文件计数）
// ---------------------------------------------------------------------------
function collectCounts(dirs, regex) {
    const out = {};
    for (const dir of dirs) {
        if (!fs.existsSync(dir)) continue;
        for (const file of walk(dir)) {
            if (!file.endsWith('.rs') && !file.endsWith('.js') && !file.endsWith('.toml')) continue;
            const n = countMatches(file, regex);
            if (n > 0) out[rel(file)] = n;
        }
    }
    return out;
}

function checkRatchet(rule, label, current, baseline) {
    let grew = false;
    for (const [file, n] of Object.entries(current)) {
        const old = baseline[file] || 0;
        if (n > old) {
            grew = true;
            fail(rule, file, `${label} 计数 ${old} -> ${n}；该功能只能由 owner 提供（见 MODULE-TREE.md）。`);
        }
    }
    let shrank = false;
    for (const [file, n] of Object.entries(baseline)) {
        if (!(file in current) || current[file] < n) {
            shrank = true;
            process.stdout.write(`[arch] 可收紧基线：${file} ${label} ${n} -> ${current[file] || 0}\n`);
        }
    }
    return { grew, shrank };
}

// ---------------------------------------------------------------------------
// R5 syscall 编号/名字唯一
// ---------------------------------------------------------------------------
function checkSyscallUnique() {
    const text = read(ABI_RS);
    const byName = new Map();
    const byNumber = new Map();
    for (const m of text.matchAll(/pub\s+const\s+(SYS_\w+)\s*:\s*u32\s*=\s*(\d+)\s*;/g)) {
        const [, name, num] = m;
        if (byName.has(name)) fail('R5', rel(ABI_RS), `syscall 名重复: ${name}`);
        byName.set(name, num);
        if (!byNumber.has(num)) byNumber.set(num, []);
        byNumber.get(num).push(name);
    }
    for (const [num, names] of byNumber) {
        if (names.length > 1) {
            fail('R5', rel(ABI_RS), `syscall 编号 ${num} 被多个常量占用: ${names.join(', ')}`);
        }
    }
}

// ---------------------------------------------------------------------------
// R6 单一命名表 / R7 FPM ABI 冻结
// ---------------------------------------------------------------------------
function checkSingleNameRegistry() {
    for (const file of walk(KERNEL_SRC)) {
        if (!file.endsWith('.rs')) continue;
        const text = read(file);
        if (/ANON_SHM_NAMES|struct\s+AnonShmName/.test(text)) {
            fail('R6', rel(file), '第二张共享内存名字表。命名 owner 是 kernel/src/ipc/namespace.rs（shm_register/shm_lookup）。');
        }
    }
}

function checkFpmAbiFrozen() {
    // FPM 迁出中（MODULE-TREE.md D3）：迁出完成前 ABI 只减不增。
    const MAX_BUNDLE_SYSCALLS = 12;
    const n = [...read(ABI_RS).matchAll(/pub\s+const\s+SYS_BUNDLE_\w+/g)].length;
    if (n > MAX_BUNDLE_SYSCALLS) {
        fail('R7', rel(ABI_RS), `SYS_BUNDLE_* 从 ${MAX_BUNDLE_SYSCALLS} 增到 ${n}。FPM 正在迁出内核，禁止新增包管理 syscall。`);
    }
}

// ---------------------------------------------------------------------------
// R8 包管理纯逻辑单一来源
// ---------------------------------------------------------------------------
function checkBundleCoreSingleSource() {
    // 纯逻辑（类型/JSON/manifest/记录编解码/策略）的 owner 是 shared/bundle。
    // 内核 fpm 目录不得再出现同名实现（迁出中只允许 FS/进程耦合部分）。
    const forbidden = ['entry.rs', 'json.rs', 'manifest.rs', 'codec.rs', 'policy.rs'];
    for (const name of forbidden) {
        const file = path.join(KERNEL_SRC, 'fpm', name);
        if (fs.existsSync(file)) {
            fail('R8', rel(file), `包管理纯逻辑重复实现。owner 是 shared/bundle/src/${name}。`);
        }
    }
}

// ---------------------------------------------------------------------------
// R9 可摘除性：service.conf 里的每个服务都要在缺失矩阵中声明
// ---------------------------------------------------------------------------
function checkServiceAbsenceMatrix() {
    if (!fs.existsSync(REMOVABILITY)) {
        fail('R9', rel(REMOVABILITY), '可摘除性文档缺失');
        return;
    }
    const cfg = JSON.parse(read(IMAGE_CONFIG));
    const entry = (cfg.fixed_files || []).find(f => f.path === '/Config/system/service.conf');
    if (!entry) {
        fail('R9', rel(IMAGE_CONFIG), '找不到 /Config/system/service.conf');
        return;
    }
    const services = new Set(
        entry.content
            .split(/\r?\n/)
            .map(line => line.trim())
            .filter(line => line && !line.startsWith('#'))
            .map(line => line.split(/\s+/)[0])
            .filter(Boolean),
    );
    const doc = read(REMOVABILITY);
    const documented = new Set(
        [...doc.matchAll(/^\|\s*`([a-zA-Z0-9_.-]+)`/gm)].map(m => m[1]),
    );
    for (const service of services) {
        if (!documented.has(service)) {
            fail('R9', rel(REMOVABILITY), `服务 '${service}' 未在缺失矩阵中声明缺失语义。`);
        }
    }
}

// ---------------------------------------------------------------------------
// R10 syscall 指令唯一出口
// ---------------------------------------------------------------------------
const SYSCALL_EXITS = path.join(ROOT, 'docs', 'architecture', 'syscall-exits.txt');

function checkSyscallExits() {
    const allowed = readList(SYSCALL_EXITS);
    if (allowed.length === 0) {
        fail('R10', rel(SYSCALL_EXITS), '出口白名单为空或文件缺失');
        return;
    }
    for (const dir of ['userspace', 'drivers', 'packages']) {
        const base = path.join(ROOT, dir);
        if (!fs.existsSync(base)) continue;
        for (const file of walk(base)) {
            if (!file.endsWith('.rs')) continue;
            const text = read(file);
            if (!text.includes('"syscall"')) continue;
            const hasAsm = text
                .split(/\r?\n/)
                .some(line => line.includes('"syscall"') && !line.trim().startsWith('//'));
            if (!hasAsm) continue;
            const name = rel(file);
            if (!allowed.some(prefix => name.startsWith(prefix))) {
                fail('R10', name, '直接执行 syscall；唯一出口是 userspace/libs/libsystem/src/impl_x86_64.rs。');
            }
        }
    }
}

// ---------------------------------------------------------------------------
// R11 网络驱动不得新增在内核态
// ---------------------------------------------------------------------------
const DRIVER_EXCEPTIONS = path.join(ROOT, 'docs', 'architecture', 'kernel-driver-exceptions.txt');

function checkNetworkKmods() {
    const cfg = JSON.parse(read(IMAGE_CONFIG));
    const allowed = new Set(readList(DRIVER_EXCEPTIONS));
    for (const entry of (cfg.kmods?.list || [])) {
        const name = String(entry.name || '').replace(/\.kmod$/, '');
        if (/net|nic|ethernet|wifi/i.test(name) && !allowed.has(name)) {
            fail(
                'R11',
                rel(IMAGE_CONFIG),
                `网络驱动 '${name}' 不允许作为内核 kmod；目标见 docs/architecture/NETWORK.md。`,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 主流程
// ---------------------------------------------------------------------------
function fail(rule, file, message) {
    failures.push({ rule, file, message });
}

function runChecks() {
    failures.length = 0;
    checkKernelModules();
    if (DUMP_MODS) return failures;
    checkRootfsLayout();
    checkSyscallUnique();
    checkSingleNameRegistry();
    checkFpmAbiFrozen();
    checkBundleCoreSingleSource();
    checkServiceAbsenceMatrix();
    checkSyscallExits();
    checkNetworkKmods();

    const baseline = loadBaseline();
    const scanDirs = [
        path.join(ROOT, 'kernel', 'src'),
        path.join(ROOT, 'userspace'),
        path.join(ROOT, 'drivers'),
        path.join(ROOT, 'packages'),
    ];
    const logCounts = collectCounts(scanDirs, /serial_line|serial_hex_line/g);
    const autoCounts = collectCounts(scanDirs, /AUTOSTART|autostart/g);

    if (UPDATE) {
        const next = { version: 1, log: logCounts, autostart: autoCounts };
        fs.writeFileSync(BASELINE_PATH, JSON.stringify(next, null, 2) + '\n');
        process.stdout.write(`[arch] 基线已更新：${rel(BASELINE_PATH)}\n`);
        return failures;
    }

    checkRatchet('R3', 'serial_line', logCounts, baseline.log);
    checkRatchet('R4', 'AUTOSTART', autoCounts, baseline.autostart);
    return failures;
}

function formatFailures(list) {
    let out = `[arch] FAIL: ${list.length} 项违规\n\n`;
    let lastRule = '';
    for (const f of list) {
        if (f.rule !== lastRule) {
            out += `${f.rule}\n`;
            lastRule = f.rule;
        }
        out += `  ${f.file}: ${f.message}\n`;
    }
    out += '\n规则说明见 docs/architecture/MODULE-TREE.md。\n';
    return out;
}

/// build.js / CI 入口：失败抛异常，成功返回 true。
function check() {
    const list = runChecks();
    if (list.length === 0) {
        process.stdout.write('[arch] OK: 模块白名单 / rootfs 布局 / 日志通道 / 自启动 / syscall 唯一性 / 可摘除性\n');
        return true;
    }
    throw new Error(formatFailures(list));
}

if (require.main === module) {
    const list = runChecks();
    if (DUMP_MODS) process.exit(0);
    if (UPDATE) process.exit(0);
    if (list.length === 0) {
        process.stdout.write('[arch] OK: 模块白名单 / rootfs 布局 / 日志通道 / 自启动 / syscall 唯一性 / 可摘除性\n');
        process.exit(0);
    }
    process.stderr.write(formatFailures(list));
    process.exit(1);
}

module.exports = { check };

