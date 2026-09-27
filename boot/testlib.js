// boot/testlib.js — 统一 QEMU 测试驱动库（x86_64）
//
// 后续所有阶段测试（syscall_abi / signal / isolation / smp / 压力测试）都基于本库。
// 能力：
//   * 用 qemu-system-x86_64 无头启动 disk.img（可配 -smp / 额外 args）
//   * 串口写入日志文件（-serial file:）— 捕获内核异常/panic 转储 + 崩溃检测
//   * QMP 连接：pmemsave 抓 VGA 文本、send-key 注入按键、human-monitor-command
//   * 断言：VGA 文本含/不含、串口含/不含、无三重错误复位
//
// 设计原则：串口最可靠（不受 CR3/VGA 状态影响），VGA 抓帧验证正常运行状态。

'use strict';
const { spawn } = require('child_process');
const net  = require('net');
const fs   = require('fs');
const path = require('path');

const QEMU = process.env.QEMU || 'qemu-system-x86_64';
const ROOT = path.resolve(__dirname, '..');
// Dynamic ELF loading and the first filesystem access are currently slow on
// the emulated target. Keep one tunable multiplier so tests do not confuse
// slow progress with a hung VM; set FORMA_TEST_TIMEOUT_SCALE=1 for profiling.
const TEST_TIMEOUT_SCALE = Math.max(1, Number(process.env.FORMA_TEST_TIMEOUT_SCALE || 5));
const testTimeout = timeout => Math.ceil(timeout * TEST_TIMEOUT_SCALE);
const UEFI_DIR = path.join(ROOT, 'boot', 'forma-boot');
const ESP = path.join(UEFI_DIR, 'esp');
const OVMF = path.join(UEFI_DIR, 'ovmf', 'OVMF.fd');
const ESP_QEMU = ESP.replace(/\\/g, '/');

const sleep = ms => new Promise(r => setTimeout(r, ms));
const SESSION_VMS = new Map();

function timeoutError(label, vm) {
  const serial = vm.serial();
  return new Error(`timeout waiting for ${label}\n--- VGA ---\n${vm._lastVga?.text || '(unavailable)'}\n--- SERIAL ---\n${serial}`);
}

function containsScreenText(screen, needle) {
  if (screen.text.includes(needle)) return true;
  const compact = text => text.replace(/\s+/g, ' ').trim();
  return compact(screen.text).includes(compact(needle));
}

async function waitScreen(vm, needle, timeout = 12000) {
  const deadline = Date.now() + testTimeout(timeout);
  while (Date.now() < deadline) {
    const screen = await vm.vga();
    vm._lastVga = screen;
    if (containsScreenText(screen, needle)) return screen;
    await sleep(100);
  }
  throw timeoutError(`screen text ${JSON.stringify(needle)}`, vm);
}

function hasPrompt(screen) {
  return screen.rows.some(row => /\$\s*$/.test(row));
}

function promptCount(screen) {
  return screen.rows.reduce((count, row) => count + (/\$\s*$/.test(row) ? 1 : 0), 0);
}

function serialPromptCount(serial) {
  // 内核 [S] sc/nr 打点会与 shell 提示符挤在同一行（".../root]$ [S] sc pid=..."），
  // 用提示符特征 "]$" 计数，否则命令完成的 prompt 永远计不到。
  return serial
    .replace(/\r/g, '')
    .split('\n')
    .reduce((count, line) => count + (line.includes(']$') ? 1 : 0), 0);
}

async function waitPrompt(vm, timeout = 12000, previous = null) {
  const deadline = Date.now() + testTimeout(timeout);
  // VGA snapshots contain only a rolling serial tail, so a long command can
  // evict the old prompt and make the count decrease.  The serial file is
  // complete and is the reliable completion counter for command waits.
  const previousSerial = previous && typeof previous === 'object'
    ? previous.serial
    : null;
  const previousPrompts = previousSerial === null
    ? 0
    : serialPromptCount(previousSerial);
  while (Date.now() < deadline) {
    const screen = await vm.vga();
    vm._lastVga = screen;
    const serial = vm.serial();
    const serialPrompts = serialPromptCount(serial);
    // GOP consoles do not update the legacy VGA text buffer.  The serial
    // mirror is the authoritative completion signal; requiring both signals
    // makes every completed command wait until the timeout.
    if (serialPrompts > previousPrompts && (!previous || hasPrompt(screen) || serialPrompts > 0)) return screen;
    await sleep(100);
  }
  throw timeoutError('shell prompt', vm);
}

async function waitVgaChange(vm, previous, timeout = 12000) {
  const deadline = Date.now() + testTimeout(timeout);
  while (Date.now() < deadline) {
    const screen = await vm.vga();
    vm._lastVga = screen;
    if (screen.text !== previous) return screen;
    await sleep(100);
  }
  throw timeoutError('VGA change', vm);
}
const send  = (s, o) => s.write(JSON.stringify(o) + '\n');

// Reserve an ephemeral loopback port immediately before spawning QEMU. This
// avoids collisions between independent test processes that used to share a
// predictable incrementing port range.
function reserveQmpPort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      const port = address && typeof address === 'object' ? address.port : 0;
      server.close(error => error ? reject(error) : resolve(port));
    });
  });
}

let PORT_SEQ = 55700 + Math.floor(Math.random() * 200);
const ACTIVE_VMS = new Set();

// 字符 → QEMU qcode 映射，用于所有回归测试。
const KEYMAP = {
  ' ': 'spc', '\n': 'ret', '\t': 'tab', '/': 'slash', '.': 'dot', '-': 'minus',
  '|': 'shift+backslash', '>': 'shift+dot', '<': 'shift+comma',
  ',': 'comma', ':': 'shift+semicolon', ';': 'semicolon',
  '=': 'equal', '_': 'shift+minus', '\\': 'backslash',
  '*': 'shift+8', '+': 'shift+equal', '!': 'shift+1', '?': 'shift+slash',
  '"': 'shift+apostrophe', "'": 'apostrophe',
};
function keysFor(ch) {
  if (ch >= 'a' && ch <= 'z') return [ch];
  if (ch >= 'A' && ch <= 'Z') return ['shift+' + ch.toLowerCase()];
  if (ch >= '0' && ch <= '9') return [ch];
  if (KEYMAP[ch]) return [KEYMAP[ch]];
  return null;
}

function connectRetry(port, maxTries = 40) {
  return new Promise((resolve, reject) => {
    let tries = 0;
    const tryOnce = () => {
      const s = net.connect(port, '127.0.0.1');
      s.once('connect', () => { s.on('error', () => {}); resolve(s); });
      s.once('error', () => {
        s.destroy();
        if (++tries > maxTries) return reject(new Error('QMP connect failed'));
        setTimeout(tryOnce, 250);
      });
    };
    tryOnce();
  });
}

// 一个受控的 QEMU 实例
class Vm {
  constructor(opts = {}) {
    this.disk    = opts.disk || path.join(ROOT, 'disk.img');
    this.smp     = opts.smp || 1;
    this.mem     = opts.mem || '256M';
    this.extra   = opts.extra || [];
    this.authenticate = opts.authenticate !== false;
    this.reuse = opts.reuse !== false;
    this.port    = PORT_SEQ++;
    this.serialF = path.join(__dirname, `_serial_${this.port}.log`).replace(/\\/g, '/');
    this.pmemN   = 0;
    this.proc    = null;
    this.sock    = null;
    this.started = false;
    this.authenticated = false;
    this._lastVga = null;
    const sessionKey = JSON.stringify({ disk: this.disk, smp: this.smp, mem: this.mem, extra: this.extra, auth: this.authenticate });
    if (this.reuse && SESSION_VMS.has(sessionKey)) return SESSION_VMS.get(sessionKey);
    this.sessionKey = sessionKey;
    if (this.reuse) SESSION_VMS.set(sessionKey, this);
    ACTIVE_VMS.add(this);
    try { fs.unlinkSync(this.serialF); } catch {}
  }

  async start() {
    if (this.started) return;
    this.port = await reserveQmpPort();
    this.serialF = path.join(__dirname, `_serial_${this.port}.log`).replace(/\\/g, '/');
    try { fs.unlinkSync(this.serialF); } catch {}
    const args = [
      '-machine', 'q35',
      // fputest/XSAVE 验证需要 AVX(qemu64 默认模型没有);内核运行时
      // 探测,对不支持的特性自动回退,对其它回归无影响。
      '-cpu', 'max',
      '-drive', `if=pflash,format=raw,readonly=on,file=${OVMF}`,
      '-device', 'ich9-ahci,id=ahci',
      '-drive', `id=root,file=${this.disk},format=raw,if=none`,
      '-device', 'ide-hd,drive=root,bus=ahci.0',
      '-drive', `id=esp,file=fat:rw:${ESP_QEMU},format=raw,if=none`,
      '-device', 'qemu-xhci,id=xhci',
      '-device', 'usb-storage,drive=esp,bus=xhci.0',
      '-vga', 'std',  // QEMU11: virtio-gpu 不更新 legacy VGA buffer, 用 std 让 pmemsave 可读
      '-m', this.mem,
      '-smp', String(this.smp),
      '-display', 'none',
      '-no-reboot', '-no-shutdown',
      '-serial', `file:${this.serialF}`,
      '-qmp', `tcp:127.0.0.1:${this.port},server,nowait`,
      ...this.extra,
    ];
    this.proc = spawn(QEMU, args, { stdio: ['ignore', 'ignore', 'pipe'] });
    this.stderr = '';
    this.proc.stderr.on('data', d => { this.stderr += d.toString(); });
    this.proc.on('error', e => { this.spawnErr = e; });
    await this.waitForQmp(15000);
    if (this.spawnErr) throw new Error(`QEMU failed to start: ${this.spawnErr.message}`);
    if (this.exited()) throw new Error(`QEMU exited before QMP connection (code ${this.proc.exitCode})${this.stderr ? `\n${this.stderr}` : ''}`);
    await sleep(200);
    send(this.sock, { execute: 'qmp_capabilities' });
    await sleep(200);
    // The interactive system now starts at login. Keep existing headless
    // regression cases focused on their command under test by authenticating
    // the built-in root account. Boot diagnostics can opt out to inspect the
    // pre-authentication screen.
    if (this.authenticate) {
      await waitScreen(this, 'FormaOS login:', 60000);
      await this.type('root');
      await this.key('ret');
      await waitScreen(this, 'Password:', 10000);
      await this.type('root');
      await this.key('ret');
      await waitPrompt(this, 60000);
      this.authenticated = true;
    }
    this.started = true;
  }

  async waitForQmp(timeout) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
      if (this.spawnErr) throw new Error(`QEMU failed to start: ${this.spawnErr.message}`);
      if (this.exited()) throw new Error(`QEMU exited before QMP connection (code ${this.proc.exitCode})${this.stderr ? `\n${this.stderr}` : ''}`);
      try {
        this.sock = await connectRetry(this.port, 1);
        return;
      } catch {}
      await sleep(100);
    }
    throw new Error(`QEMU QMP did not become ready within ${timeout}ms${this.stderr ? `\n${this.stderr}` : ''}`);
  }

  async key(combo) {
    const keys = combo.split('+').map(k => ({ type: 'qcode', data: k }));
    send(this.sock, { execute: 'send-key', arguments: { keys } });
    await sleep(55);
  }
  async type(str) {
    for (const ch of str) { const c = keysFor(ch); if (c) await this.key(c[0]); }
  }
  // 输入一行并回车
  async line(str, { wait = true } = {}) {
    const before = await this.vga();
    const beforeSerial = this.serial();
    await this.type(str);
    await this.key('ret');
    return wait
      ? waitPrompt(this, 30000, { text: before.text, serial: beforeSerial })
      : waitVgaChange(this, before.text);
  }

  // 抓一块物理内存
  async pmem(addr, size) {
    const tmp = path.join(__dirname, `_pm_${this.port}_${this.pmemN++}.bin`).replace(/\\/g, '/');
    try { fs.unlinkSync(tmp); } catch {}
    send(this.sock, { execute: 'pmemsave', arguments: { val: addr, size, filename: tmp } });
    for (let i = 0; i < 40; i++) {
      await sleep(80);
      if (fs.existsSync(tmp) && fs.statSync(tmp).size >= size) break;
    }
    const b = fs.existsSync(tmp) ? fs.readFileSync(tmp) : Buffer.alloc(size);
    try { fs.unlinkSync(tmp); } catch {}
    return b;
  }

  // 抓 VGA 文本（80x25），返回 { rows:[...], text:全文 }
  async vga() {
    const v = await this.pmem(0xB8000, 4000);
    const vgaRows = [];
    for (let r = 0; r < 25; r++) {
      let s = '';
      for (let c = 0; c < 80; c++) {
        const ch = v[(r * 80 + c) * 2];
        s += (ch >= 32 && ch < 127) ? String.fromCharCode(ch) : ' ';
      }
      vgaRows.push(s.replace(/\s+$/, ''));
    }
    // GOP firmware does not expose the legacy text buffer as the visible
    // console. The kernel mirrors its console to COM1, so include a sanitized
    // serial tail while retaining VGA rows for legacy-buffer-specific tests.
    const serialRows = this.serial()
      .replace(/\x1b\[[0-?]*[ -\/]*[@-~]/g, '')
      .replace(/\r/g, '')
      .split('\n')
      .slice(-200);
    const rows = [...vgaRows, ...serialRows];
    return { rows, text: rows.join('\n') };
  }

  // 读当前串口日志
  serial() { try { return fs.readFileSync(this.serialF, 'utf8'); } catch { return ''; } }

  // QEMU 是否已复位/退出（三重错误在 -no-reboot 下会让进程退出）
  exited() { return this.proc && this.proc.exitCode !== null; }

  async stop() {
    if (this.reuse) return;
    await this.forceStop();
  }

  async forceStop() {
    try { send(this.sock, { execute: 'quit' }); } catch {}
    await sleep(200);
    try { this.proc.kill(); } catch {}
    try { this.sock.destroy(); } catch {}
    await sleep(100);
    try { fs.unlinkSync(this.serialF); } catch {}
    ACTIVE_VMS.delete(this);
    if (this.sessionKey && SESSION_VMS.get(this.sessionKey) === this) SESSION_VMS.delete(this.sessionKey);
    this.started = false;
  }
}

async function stopAllVms() {
  await Promise.all(Array.from(ACTIVE_VMS, vm => vm.forceStop()));
}

async function resetAllVms() {
  await stopAllVms();
}

// ---- 断言辅助 ----------------------------------------------------------
class AssertionError extends Error {}
function assert(cond, msg) { if (!cond) throw new AssertionError(msg); }
function vgaHas(vm_vga, needle, msg) {
  assert(vm_vga.text.includes(needle), msg || `VGA 未包含 "${needle}"\n--- VGA ---\n${vm_vga.text}`);
}
function vgaNotHas(vm_vga, needle, msg) {
  assert(!vm_vga.text.includes(needle), msg || `VGA 不应包含 "${needle}"`);
}
function vgaHasNormalized(vm_vga, needle, msg) {
  assert(containsScreenText(vm_vga, needle), msg || `VGA missing ${JSON.stringify(needle)}\n--- VGA ---\n${vm_vga.text}`);
}
function vgaNotHasNormalized(vm_vga, needle, msg) {
  assert(!containsScreenText(vm_vga, needle), msg || `VGA unexpectedly contains ${JSON.stringify(needle)}`);
}
function serialHas(txt, needle, msg) {
  assert(txt.includes(needle), msg || `串口未包含 "${needle}"\n--- SERIAL ---\n${txt}`);
}
function noCrash(vm) {
  const s = vm.serial();
  assert(!/KERNEL EXCEPTION|KERNEL PANIC|check_exception/.test(s),
    `检测到内核异常/panic:\n${s}`);
  assert(!vm.exited(), 'QEMU 已复位/退出（疑似三重错误）');
}

module.exports = {
  Vm, sleep, waitScreen, waitPrompt, waitVgaChange, stopAllVms, resetAllVms, AssertionError, assert,
  vgaHas: vgaHasNormalized, vgaNotHas: vgaNotHasNormalized, serialHas, noCrash,
  ROOT, QEMU,
};
