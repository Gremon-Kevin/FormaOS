// boot/_ttygpu_shot.js — 验证 tty 输出上到 virtio-gpu 显示面
// 只挂 virtio-gpu-pci（无 -vga std）；screendump 带 device=gpu0 参数抓 virtio 面。
// 流程: 启动 → 等 login → screendump#1 → 登录 root/root → 跑 hello → screendump#2
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = process.env.TVG_LOG || 'D:/formasrc/boot/_ttygpu_shot_serial.log';
try { fs.unlinkSync(LOG); } catch {}
const QMP = parseInt(process.env.TVG_QMP || '56005', 10);
const PPM1 = process.env.TVG_PPM1 || 'D:/formasrc/boot/_ttygpu_shot1.ppm';
const PPM2 = process.env.TVG_PPM2 || 'D:/formasrc/boot/_ttygpu_shot2.ppm';
try { fs.unlinkSync(PPM1); } catch {}
try { fs.unlinkSync(PPM2); } catch {}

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

function ppmStats(path) {
  try {
    const b = fs.readFileSync(path);
    if (b.length < 16) return null;
    let off = 3;
    let dim = '';
    while (true) {
      const e = b.indexOf('\n', off);
      const l = b.slice(off, e).toString().trim();
      off = e + 1;
      if (!l.startsWith('#')) { dim = l; break; }
    }
    const [w, h] = dim.split(/\s+/).map(x => parseInt(x, 10));
    off = b.indexOf('\n', off) + 1;
    const data = b.slice(off);
    let nonzero = 0;
    for (let i = 0; i + 2 < data.length; i += 3) {
      if (data[i] !== 0 || data[i + 1] !== 0 || data[i + 2] !== 0) nonzero++;
    }
    return { w, h, nonzero, bytes: data.length };
  } catch (e) { return null; }
}

(async () => {
  const s = await connect(QMP, 40);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });
  console.log('[qmp] connected');

  const gotLogin = await waitLog('FormaOS login:', 90000);
  console.log('[boot] login prompt:', gotLogin);
  if (!gotLogin) { process.exit(1); }

  await hmp(s, `screendump ${PPM1} gpu0`);
  await sleep(400);
  const s1 = ppmStats(PPM1);
  console.log('[shot1 virtio]', JSON.stringify(s1));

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
  const gotHello = await waitLog('real std runtime', 30000);
  console.log('[boot] hello output on serial:', gotHello);
  await sleep(1500);

  await hmp(s, `screendump ${PPM2} gpu0`);
  await sleep(400);
  const s2 = ppmStats(PPM2);
  console.log('[shot2 virtio]', JSON.stringify(s2));

  const d = (s2 ? s2.nonzero : 0) - (s1 ? s1.nonzero : 0);
  console.log('[RESULT] nonzero delta =', d);
  if (s1 && s2 && d > 50) {
    console.log('[RESULT] PASS: virtio display updated (tty on screen)');
    process.exit(0);
  } else {
    console.log('[RESULT] FAIL: virtio display not updated');
    process.exit(2);
  }
})().catch(e => { console.error('[ERR]', e.message); process.exit(1); });
