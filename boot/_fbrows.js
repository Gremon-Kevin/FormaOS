const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');
const LOG = 'D:/formasrc/boot/_fbrows_serial.log';
try { fs.unlinkSync(LOG); } catch {}
const QMP = 55994;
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
(async () => {
  const s = await connect(QMP, 80);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });
  const t0 = Date.now();
  while (Date.now() - t0 < 120000) {
    try { if (fs.readFileSync(LOG, 'utf8').includes('FormaOS login:')) break; } catch {}
    await sleep(500);
  }
  console.log('[rows] boot done');
  // 0x29f0000 完整 128KB（25 行 @5120B/行）分块读
  const b = [];
  for (let k = 0; k < 32; k++) {
    const part = parseBytes(await hmp(s, 'xp /4096bx 0x' + (0x29f0000 + k * 0x1000).toString(16)));
    b.push(...part);
    await sleep(120);
  }
  console.log('[rows] total bytes: ' + b.length);
  const lineNz = [];
  for (let i = 0; i < b.length; i += 5120) {
    lineNz.push(b.slice(i, i + 5120).filter(x => x !== 0).length);
  }
  console.log('[rows] 25-line nonzero per 5120B: ' + lineNz.join(','));
  // 每行白像素
  const whiteLine = [];
  for (let i = 0; i < b.length; i += 5120) {
    let c = 0;
    for (let j = i; j + 4 <= i + 5120; j += 4) {
      const v = b[j] | (b[j+1] << 8) | (b[j+2] << 16) | (b[j+3] << 24);
      if (v === 0x00ffffff) c++;
    }
    whiteLine.push(c);
  }
  console.log('[rows] 25-line whitePx: ' + whiteLine.join(','));
  // 0x28c1000 完整 128KB（32 页）检查
  const b2 = [];
  for (let k = 0; k < 32; k++) {
    const part = parseBytes(await hmp(s, 'xp /4096bx 0x' + (0x28c1000 + k * 0x1000).toString(16)));
    b2.push(...part);
    await sleep(120);
  }
  const l2 = [];
  for (let i = 0; i < b2.length; i += 5120) l2.push(b2.slice(i, i + 5120).filter(x => x !== 0).length);
  console.log('[rows] 0x28c1000 25-line nonzero: ' + l2.join(','));
  const w2 = [];
  for (let i = 0; i < b2.length; i += 5120) {
    let c = 0;
    for (let j = i; j + 4 <= i + 5120; j += 4) {
      const v = b2[j] | (b2[j+1] << 8) | (b2[j+2] << 16) | (b2[j+3] << 24);
      if (v === 0x00ffffff) c++;
    }
    w2.push(c);
  }
  console.log('[rows] 0x28c1000 25-line whitePx: ' + w2.join(','));
  // GOP fb 0x80000000 检查
  const b3 = parseBytes(await hmp(s, 'xp /4096bx 0x80000000'));
  const l3 = [];
  for (let i = 0; i < b3.length; i += 5120) l3.push(b3.slice(i, i + 5120).filter(x => x !== 0).length);
  console.log('[rows] 0x80000000 25-line nonzero: ' + l3.join(','));
  const b4 = parseBytes(await hmp(s, 'xp /4096bx 0x80000000' + ''));
  const w4 = [];
  for (let i = 0; i < b4.length; i += 5120) {
    let c = 0;
    for (let j = i; j + 4 <= i + 5120; j += 4) {
      const v = b4[j] | (b4[j+1] << 8) | (b4[j+2] << 16) | (b4[j+3] << 24);
      if (v === 0x00ffffff) c++;
    }
    w4.push(c);
  }
  console.log('[rows] 0x80000000 25-line whitePx: ' + w4.join(','));
  process.exit(0);
})().catch(e => { console.error(e); process.exit(1); });