// boot/_fbdump.js — dump 候选渲染区内容
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = 'D:/formasrc/boot/_fbdump_serial.log';
try { fs.unlinkSync(LOG); } catch {}
const QMP = 55995;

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
  const r = m.return;
  return typeof r === 'object' ? JSON.stringify(r) : (r || '');
}
function parseBytes(hexStr) {
  const out = [];
  for (const m of hexStr.matchAll(/0x([0-9a-f]{2})/gi)) out.push(parseInt(m[1], 16));
  return out;
}
function u32s(b) {
  const out = [];
  for (let i = 0; i + 4 <= b.length; i += 4) {
    out.push((b[i] | (b[i+1] << 8) | (b[i+2] << 16) | (b[i+3] << 24)) >>> 0);
  }
  return out;
}

(async () => {
  const s = await connect(QMP, 80);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });
  const t0 = Date.now();
  while (Date.now() - t0 < 120000) {
    try { if (fs.readFileSync(LOG, 'utf8').includes('FormaOS login:')) break; } catch {}
    await sleep(500);
  }
  console.log('[dump] boot done');

  for (const [name, addr] of [['0x28c1000(virtio)', 0x28c1000], ['0x29f0000', 0x29f0000], ['0x2a00000', 0x2a00000], ['0x2c00000', 0x2c00000], ['0x80000000(high)', 0x80000000]]) {
    const b = parseBytes(await hmp(s, `xp /256bx 0x${addr.toString(16)}`));
    const nz = b.filter(x => x !== 0).length;
    console.log(`[dump] ${name}: nonzero=${nz}/256`);
    const words = u32s(b.slice(0, 32));
    console.log('[dump]   u32 head:', words.map(w => '0x' + w.toString(16).padStart(8, '0')).join(' '));
  }
  await hmp(s, 'screendump D:/formasrc/boot/_fb_screen.ppm');
  console.log('[dump] screendump saved');
  process.exit(0);
})().catch(e => { console.error(e); process.exit(1); });
