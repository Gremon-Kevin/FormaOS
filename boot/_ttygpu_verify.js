// boot/_ttygpu_verify.js — 验证 tty 输出是否渲染到 virtio-gpu framebuffer
// 流程: 启动 QEMU(-vga std + virtio-gpu-pci) → 等 login → 读 fb 基线 →
//       登录 root/root → 运行 hello → 读 fb 后测 → 对比非零像素。
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = process.env.TVG_LOG || 'D:/formasrc/boot/_ttygpu_serial.log';
try { fs.unlinkSync(LOG); } catch {}
const QMP = parseInt(process.env.TVG_QMP || '55998', 10);
const FB = '0x28a1000';      // virtio framebuffer 物理地址
const STRIDE = 5120;         // 1280 x 4B
const ROWS = [0, 8, 16, 24, 32, 40, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256];

const KEYMAP = { ' ': 'spc', '\n': 'ret', '\t': 'tab', '/': 'slash', '.': 'dot', '-': 'minus', '_': 'shift+minus', ':': 'shift+semicolon' };
function keysFor(ch) {
  if (ch >= 'a' && ch <= 'z') return [ch];
  if (ch >= 'A' && ch <= 'Z') return ['shift+' + ch.toLowerCase()];
  if (ch >= '0' && ch <= '9') return [ch];
  if (KEYMAP[ch]) return [KEYMAP[ch]];
  return null;
}

const qemu = spawn('qemu-system-x86_64', [
  '-machine', 'q35',
  '-drive', 'if=pflash,format=raw,readonly=on,file=D:/formasrc/boot/forma-boot/ovmf/OVMF.fd',
  '-device', 'ich9-ahci,id=ahci',
  '-drive', 'id=root,file=D:/formasrc/disk.img,format=raw,if=none',
  '-device', 'ide-hd,drive=root,bus=ahci.0',
  '-drive', 'id=esp,file=fat:rw:D:/formasrc/boot/forma-boot/esp,format=raw,if=none',
  '-device', 'qemu-xhci,id=xhci',
  '-device', 'usb-storage,drive=esp,bus=xhci.0',
  '-vga', 'std',
  '-device', 'virtio-gpu-pci,id=gpu0',
  '-m', '512M', '-smp', '4',
  '-display', 'none', '-no-reboot', '-no-shutdown',
  '-serial', `file:${LOG}`,
  '-qmp', `tcp:127.0.0.1:${QMP},server,nowait`,
], { stdio: 'ignore' });

const sleep = ms => new Promise(r => setTimeout(r, ms));
function connect(port, tries) {
  return new Promise((resolve, reject) => {
    const s = net.connect(port, '127.0.0.1');
    const onErr = () => { s.destroy(); if (--tries <= 0) reject(new Error('qmp')); else setTimeout(() => connect(port, tries).then(resolve, reject), 250); };
    s.once('connect', () => { s.on('error', () => {}); resolve(s); });
    s.once('error', onErr);
  });
}
let pending = {}, idc = 1;
function send(s, o) { return new Promise((resolve) => { const id = idc++; pending[id] = resolve; s.write(JSON.stringify(Object.assign({ id }, o)) + '\n'); }); }
function onData(s, buf) {
  for (const l of buf.toString().split('\n').filter(x => x.trim())) {
    let m; try { m = JSON.parse(l); } catch { continue; }
    if (m.id && pending[m.id]) { pending[m.id](m); delete pending[m.id]; }
  }
}
async function hmp(s, cmd) {
  const m = await send(s, { execute: 'human-monitor-command', arguments: { 'command-line': cmd } });
  return m.return || '';
}
async function key(s, combo) {
  const keys = combo.split('+').map(k => ({ type: 'qcode', data: k }));
  await send(s, { execute: 'send-key', arguments: { keys } });
  await sleep(40);
}
async function type(s, text) {
  for (const ch of text) {
    const k = keysFor(ch);
    if (k) for (const c of k) await key(s, c);
  }
}

function waitLog(pattern, timeoutMs) {
  return new Promise((resolve) => {
    const t0 = Date.now();
    const iv = setInterval(() => {
      let txt = '';
      try { txt = fs.readFileSync(LOG, 'utf8'); } catch {}
      if (txt.includes(pattern)) { clearInterval(iv); resolve(true); }
      else if (Date.now() - t0 > timeoutMs) { clearInterval(iv); resolve(false); }
    }, 200);
  });
}

async function readFbStats(s, fbAddr) {
  const stats = {};
  for (const y of ROWS) {
    const addr = (fbAddr + y * STRIDE).toString(16);
    const hex = (await hmp(s, `xp /5120bx 0x${addr}`)) || '';
    // 解析 "addr: b0 b1 b2 ..." 中的字节
    const bytes = hex.replace(/^[0-9a-f]+:\s*/, '').trim().split(/\s+/).filter(x => /^[0-9a-f]{2}$/i.test(x)).map(x => parseInt(x, 16));
    const nonzero = bytes.filter(b => b !== 0).length;
    stats[y] = nonzero;
  }
  return stats;
}

function parseFbPhys(logText) {
  const m = logText.match(/\[virtio-gpu\] fb_phys=0x([0-9a-f]+)/i);
  return m ? parseInt(m[1], 16) : null;
}

(async () => {
  const s = await connect(QMP, 40);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });
  console.log('[qmp] connected');

  const gotLogin = await waitLog('FormaOS login:', 90000);
  console.log('[boot] login prompt:', gotLogin);
  if (!gotLogin) { process.exit(1); }

  const logText = fs.readFileSync(LOG, 'utf8');
  const fbPhys = parseFbPhys(logText);
  console.log('[fb] fb_phys =', fbPhys ? '0x' + fbPhys.toString(16) : 'NOT FOUND');
  if (!fbPhys) { process.exit(1); }

  // 调试：打印一次 xp 原始返回
  const probe = await hmp(s, `xp /16bx 0x${fbPhys.toString(16)}`);
  console.log('[fb] xp raw return:', JSON.stringify(probe).slice(0, 400));

  const before = await readFbStats(s, fbPhys);
  console.log('[fb] baseline nonzero/row:', JSON.stringify(before));

  await type(s, 'root');
  await key(s, 'ret');
  await sleep(300);
  await type(s, 'root');
  await key(s, 'ret');

  const gotSh = await waitLog('[/Users/root]$', 30000);
  console.log('[boot] shell prompt:', gotSh);
  if (!gotSh) { process.exit(1); }

  await type(s, 'hello');
  await key(s, 'ret');
  const gotHello = await waitLog('Hello from FormaOS', 30000);
  console.log('[boot] hello output on serial:', gotHello);
  await sleep(1500);

  const after = await readFbStats(s, fbPhys);
  console.log('[fb] after  nonzero/row:', JSON.stringify(after));

  let totalBefore = 0, totalAfter = 0;
  for (const y of ROWS) { totalBefore += before[y]; totalAfter += after[y]; }
  console.log('[fb] total nonzero bytes: before=' + totalBefore + ' after=' + totalAfter);
  const delta = totalAfter - totalBefore;
  if (delta > 0) {
    console.log('[RESULT] PASS: tty output rendered to GPU framebuffer (+' + delta + ' bytes)');
  } else {
    console.log('[RESULT] FAIL: no new pixels on GPU framebuffer');
  }
  process.exit(delta > 0 ? 0 : 2);
})().catch(e => { console.error('[ERR]', e.message); process.exit(1); });
