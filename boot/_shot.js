const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');
const LOG = 'D:/formasrc/boot/_shot_serial.log';
try { fs.unlinkSync(LOG); } catch {}
const QMP = 55996;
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
(async () => {
  const s = await connect(QMP, 80);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });
  const t0 = Date.now();
  while (Date.now() - t0 < 120000) {
    try { if (fs.readFileSync(LOG, 'utf8').includes('FormaOS login:')) break; } catch {}
    await sleep(500);
  }
  console.log('[shot] boot done');
  // wait a moment for last render+flush
  await sleep(3000);
  const r = await send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'screendump D:/formasrc/boot/_gpu_shot.ppm' } });
  console.log('[shot] screendump: ' + JSON.stringify(r));
  // also dump both fbs to correlate
  const r29 = await send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'xp /4096bx 0x29f0000' } });
  console.log('[shot] 0x29f0000 firstKB nonzero: ' + (typeof r29.return === 'string' ? (r29.return.match(/0x[1-9a-f][0-9a-f]/gi) || []).length : -1));
  const r28 = await send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'xp /4096bx 0x28c1000' } });
  console.log('[shot] 0x28c1000 firstKB nonzero: ' + (typeof r28.return === 'string' ? (r28.return.match(/0x[1-9a-f][0-9a-f]/gi) || []).length : -1));
  process.exit(0);
})().catch(e => { console.error(e); process.exit(1); });
