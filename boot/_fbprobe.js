// boot/_fbprobe.js — 探测内核 console 渲染到了哪个物理 fb
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = 'D:/formasrc/boot/_fbprobe_serial.log';
try { fs.unlinkSync(LOG); } catch {}
const QMP = 55997;
const CANDIDATES = [
  0x28c1000, 0x28a1000, 0x80000000, 0x80001000, 0xfc000000, 0xfd000000,
  0x40000000, 0x10000000, 0x20000000, 0xa0000000,
];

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
  return (m.return && typeof m.return === 'object') ? JSON.stringify(m.return) : (m.return || '');
}
function countNonzero(hexStr) {
  const m = hexStr.match(/0x([0-9a-f]{2})/gi) || [];
  return m.filter(x => parseInt(x.slice(2), 16) !== 0).length;
}

(async () => {
  const s = await connect(QMP, 80);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });
  // 等 login（内核日志已渲染）
  const t0 = Date.now();
  while (Date.now() - t0 < 120000) {
    try { if (fs.readFileSync(LOG, 'utf8').includes('FormaOS login:')) break; } catch {}
    await sleep(500);
  }
  console.log('[probe] boot done, scanning candidates:');
  for (const addr of CANDIDATES) {
    const hex = await hmp(s, `xp /5120bx 0x${addr.toString(16)}`);
    const nz = countNonzero(hex);
    console.log(`  0x${addr.toString(16)}: nonzero=${nz}/5120`);
    if (nz > 50) break; // 找到主渲染 fb
  }
  process.exit(0);
})().catch(e => { console.error(e); process.exit(1); });
