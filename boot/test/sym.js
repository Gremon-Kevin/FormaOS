// 内核符号解析：把 QMP 抓到的运行时 RIP 落回函数名。
//
// 内核 ELF 链接基址是 0（kernel/linker.ld: `. = 0`），运行时由引导器整体搬到
// 物理地址 base 上，串口里 `Kernel loaded: entry=..., physical=0x...` 就是
// 那个 base。所以：符号地址 = 运行时地址 - base。
const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const ELF = path.join(__dirname, '..', '..', 'kernel', 'target', 'x86_64-unknown-none', 'release', 'forma-os');
const CACHE = path.join(__dirname, '_symcache.json');

function nmPath() {
    // 宿主三元组/通道名按环境推导（不写死机器或固定通道），与 build.js 同规则。
    if (process.env.FORMA_LLVM_NM) return process.env.FORMA_LLVM_NM;
    let host = process.platform === 'win32' ? 'x86_64-pc-windows-gnu' : 'x86_64-unknown-linux-gnu';
    try {
        const probe = execFileSync('rustc', ['-vV'], { encoding: 'utf8' });
        const m = /host:\s*(\S+)/.exec(probe);
        if (m) host = m[1];
    } catch { /* 退回平台默认 */ }
    const toolchain = process.env.FORMA_RUSTUP_TOOLCHAIN
        || (process.platform === 'win32' ? `nightly-${host.replace(/-msvc$/, '-gnu')}` : 'nightly');
    const home = process.env.USERPROFILE || process.env.HOME || '';
    const exe = process.platform === 'win32' ? 'llvm-nm.exe' : 'llvm-nm';
    const cand = path.join(
        home, '.rustup', 'toolchains', toolchain,
        'lib', 'rustlib', host, 'bin', exe,
    );
    return fs.existsSync(cand) ? cand : 'llvm-nm';
}

let syms = null;

function load() {
    if (syms) return syms;
    try {
        const st = fs.statSync(ELF);
        if (fs.existsSync(CACHE)) {
            const c = JSON.parse(fs.readFileSync(CACHE, 'utf8'));
            if (c.mtime === st.mtimeMs && c.nm === nmPath() && c.v === 2) {
                syms = c.syms;
                return syms;
            }
        }
        const out = execFileSync(nmPath(), ['-C', '--numeric-sort', ELF], {
            encoding: 'utf8', maxBuffer: 64 << 20, stdio: ['ignore', 'pipe', 'ignore'],
        });
        const list = [];
        for (const line of out.split(/\r?\n/)) {
            const m = line.match(/^([0-9a-fA-F]{8,16})\s+([A-Za-z])\s+(.+)$/);
            if (!m) continue;
            list.push([parseInt(m[1], 16), m[3].trim(), m[2]]);
        }
        list.sort((a, b) => a[0] - b[0]);
        syms = list;
        fs.writeFileSync(CACHE, JSON.stringify({ mtime: st.mtimeMs, nm: nmPath(), v: 2, syms: list }));
    } catch {
        syms = [];
    }
    return syms;
}

/// 链接地址 → `name+0xoff`；找不到返回 null。
function resolveCode(link) {
    const s = load();
    let lo = 0, hi = s.length - 1, best = -1;
    while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (s[mid][0] <= link) { best = mid; lo = mid + 1; } else hi = mid - 1;
    }
    // 往回找最近的一个 **函数** 符号（t/T = .text）。数据符号（d/b/r）不参与。
    let i = best;
    while (i >= 0 && s[i][2] !== 't' && s[i][2] !== 'T') i--;
    if (i < 0) return null;
    // 若函数与目标之间还夹着别的符号，说明 link 不在这个函数体内 —— 保守返回
    // 最后一个函数名，但标注 (?) 让统计不把它当成确定的调用点。
    const [addr, name] = s[i];
    const off = link - addr;
    const inBody = i === best;
    return off === 0 ? name : `${name}+0x${off.toString(16)}${inBody ? '' : '(?)'}`;
}

/// 链接地址 → `name+0xoff`；找不到返回 null。
function resolve(link) {
    const s = load();
    let lo = 0, hi = s.length - 1, best = -1;
    while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (s[mid][0] <= link) { best = mid; lo = mid + 1; } else hi = mid - 1;
    }
    if (best < 0) return null;
    const [addr, name] = s[best];
    const off = link - addr;
    return off === 0 ? name : `${name}+0x${off.toString(16)}`;
}

/// 从串口文本里取内核装载基址（`physical=0x...`）。
function loadBase(serialText) {
    const m = serialText.match(/Kernel loaded: entry=0x[0-9a-fA-F]+, physical=0x([0-9a-fA-F]+)/);
    return m ? parseInt(m[1], 16) : null;
}

/// 运行时地址 → `name+0xoff`。
function resolveRuntime(rt, base) {
    if (base == null) return null;
    return resolve(rt - base);
}

module.exports = { resolve, resolveCode, resolveRuntime, loadBase, load };
