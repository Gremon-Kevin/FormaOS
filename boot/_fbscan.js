// boot/_fbscan.js — 扫描 RAM 找 WRITER 实际渲染的物理页
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = 'D:/formasrc/boot/_fbscan_serial.log';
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
  console.log('[scan] boot done');

  // 已知: fb_phys=0x28c1000 (virtio), 渲染数据疑似在 0x28a1000。
  // 1) dump 0x28a1000 开头 (GOP/virtio?) 128B
  const a = parseBytes(await hmp(s, 'xp /128bx 0x28a1000'));
  const aNz = a.filter(b => b !== 0).length;
  console.log(`[scan] 0x28a1000 first128 nonzero=${aNz}/${a.length}`);
  console.log('[scan]   bytes:', a.slice(0, 64).map(b => b.toString(16).padStart(2, '0')).join(' '));

  // 2) dump 0x28c1000 开头 128B
  const c = parseBytes(await hmp(s, 'xp /128bx 0x28c1000'));
  const cNz = c.filter(b => b !== 0).length;
  console.log(`[scan] 0x28c1000 first128 nonzero=${cNz}/${c.length}`);
  console.log('[scan]   bytes:', c.slice(0, 64).map(b => b.toString(16).padStart(2, '0')).join(' '));

  // 3) 扫描 0x2500000..0x3200000 每 0x10000 取样 64B
  console.log('[scan] coarse scan 0x2500000..0x3200000 (64B samples):');
  const found = [];
  for (let addr = 0x2500000; addr < 0x3200000; addr += 0x10000) {
    const b = parseBytes(await hmp(s, `xp /64bx 0x${addr.toString(16)}`));
    const nz = b.filter(x => x !== 0).length;
    if (nz > 8) { found.push([addr, nz]); console.log(`  0x${addr.toString(16)}: nonzero=${nz}/64`); }
  }
  // 4) 在发现区域精细扫描（每 0x1000 一行 5120B 级别太重，改为 256B 采样）
  console.log('[scan] fine scan around first hit:');
  for (const [addr] of found.slice(0, 4)) {
    for (let off = 0; off < 0x400000; off += 0x4000) {
      const a2 = addr + off;
      const b = parseBytes(await hmp(s, `xp /256bx 0x${a2.toString(16)}`));
      const nz = b.filter(x => x !== 0).length;
      if (nz > 40) console.log(`  0x${a2.toString(16)}: nonzero=${nz}/256`);
    }
  }
  process.exit(0);
})().catch(e => { console.error(e); process.exit(1); });
