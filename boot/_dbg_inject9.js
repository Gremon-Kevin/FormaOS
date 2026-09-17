const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = 'D:/formasrc/boot/_dbg_hello10.log';
try { fs.unlinkSync(LOG); } catch {}

const KEYMAP = { ' ': 'spc', '\n': 'ret', '\t': 'tab', '/': 'slash', '.': 'dot', '-': 'minus' };
function keysFor(ch) {
  if (ch >= 'a' && ch <= 'z') return [ch];
  if (ch >= 'A' && ch <= 'Z') return ['shift+' + ch.toLowerCase()];
  if (ch >= '0' && ch <= '9') return [ch];
  if (KEYMAP[ch]) return [KEYMAP[ch]];
  return null;
}

const qemu = spawn('qemu-system-x86_64', [
  '-machine','q35',
  '-drive','if=pflash,format=raw,readonly=on,file=D:/formasrc/boot/forma-boot/ovmf/OVMF.fd',
  '-device','ich9-ahci,id=ahci',
  '-drive','id=root,file=D:/formasrc/disk.img,format=raw,if=none',
  '-device','ide-hd,drive=root,bus=ahci.0',
  '-drive','id=esp,file=fat:rw:D:/formasrc/boot/forma-boot/esp,format=raw,if=none',
  '-device','qemu-xhci,id=xhci',
  '-device','usb-storage,drive=esp,bus=xhci.0',
  '-vga','std','-m','256M','-smp','1',
  '-display','none','-no-reboot','-no-shutdown',
  '-serial',`file:${LOG}`,
  '-qmp','tcp:127.0.0.1:55999,server,nowait',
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
let pending = [];
let idc = 1;
function send(s, o) { return new Promise((resolve) => { const id = idc++; pending[id] = resolve; s.write(JSON.stringify(Object.assign({ id }, o)) + '\n'); }); }
function onData(s, buf) {
  const lines = buf.toString().split('\n').filter(l => l.trim());
  for (const l of lines) {
    let m; try { m = JSON.parse(l); } catch { continue; }
    if (m.id && pending[m.id]) { pending[m.id](m); delete pending[m.id]; }
  }
}
async function key(s, combo) {
  const keys = combo.split('+').map(k => ({ type: 'qcode', data: k }));
  await send(s, { execute: 'send-key', arguments: { keys } });
  await sleep(50);
}
async function type(s, str) { for (const ch of str) { const k = keysFor(ch); if (k) await key(s, k[0]); } }
async function line(s, str) { await type(s, str); await key(s, 'ret'); }
const serial = () => { try { return fs.readFileSync(LOG, 'utf8'); } catch { return ''; } };

async function regs(s) {
  const r = await send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'info registers' } });
  const t = (typeof r.return === 'string' ? r.return : JSON.stringify(r.return || ''));
  const out = {};
  const re = /(RIP|RSP|CR2|CR3|RFL|CS|GS)\s*=\s*(0x)?([0-9a-fA-F]+)/g;
  let m;
  while ((m = re.exec(t))) { out[m[1]] = parseInt(m[3], 16); }
  return out;
}
async function xp(s, addr) {
  const r = await send(s, { execute: 'human-monitor-command', arguments: { 'command-line': `xp /1gx ${'0x' + addr.toString(16)}` } });
  const body = (typeof r.return === 'string' ? r.return : JSON.stringify(r.return || ''));
  for (const ln of body.split('\n')) {
    const m = ln.match(/^\s*(0x[0-9a-fA-F]+):\s*0x([0-9a-fA-F]+)/);
    if (m) return { raw: ln, val: BigInt(m[2]) };
  }
  return { raw: body, val: null };
}

async function walk(s, cr3, virt) {
  const idx = (shift) => Number((virt >> BigInt(shift)) & 0x1ffn);
  const lvl = (base, i) => base + BigInt(i * 8);
  const o = {};
  o.cr3 = cr3;
  let e = await xp(s, lvl(cr3, idx(39)));
  o.pml4 = e;
  if (!e.val || (e.val & 1n) === 0n) return o;
  let base = e.val & 0x000ffffffffff000n;
  e = await xp(s, lvl(base, idx(30)));
  o.pdpt = e;
  if (!e.val || (e.val & 1n) === 0n) return o;
  base = e.val & 0x000ffffffffff000n;
  e = await xp(s, lvl(base, idx(21)));
  o.pd = e;
  if (!e.val || (e.val & 1n) === 0n) return o;
  base = e.val & 0x000ffffffffff000n;
  e = await xp(s, lvl(base, idx(12)));
  o.pt = e;
  return o;
}

(async () => {
  const s = await connect(55999, 60);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });
  const deadline = Date.now() + 90000;
  while (Date.now() < deadline) {
    if (serial().includes('FormaOS login:')) break;
    await sleep(300);
  }
  await sleep(4000);
  await line(s, 'root'); await sleep(400);
  await line(s, 'root'); await sleep(2500);
  await line(s, 'hello');
  for (let i = 0; i < 8; i++) {
    await sleep(30000);
    const st = serial();
    const last = st.split('\n').filter(l => l.length).slice(-2).join(' | ');
    console.log('T+' + (30 * (i + 1)) + 's serial-tail: ' + last);
    if (st.includes('hello pass') || st.includes('PASS')) { console.log('HELLO COMPLETED'); break; }
  }
  await sleep(20000);
  console.log('=== STUCK, snapshot 1 ===');
  let r = await regs(s);
  console.log('SNAP1 RIP=%s RSP=%s CR2=%s CR3=%s RFL=%s CS=%s',
    r.RIP ? '0x' + r.RIP.toString(16) : '?',
    r.RSP ? '0x' + r.RSP.toString(16) : '?',
    r.CR2 ? '0x' + r.CR2.toString(16) : '?',
    r.CR3 ? '0x' + r.CR3.toString(16) : '?',
    r.RFL ? '0x' + r.RFL.toString(16) : '?',
    r.CS ? '0x' + r.CS.toString(16) : '?');
  if (r.CR2 && r.CR3) {
    const w = await walk(s, BigInt(r.CR3), BigInt(r.CR2));
    console.log('WALK cr2:', JSON.stringify({ pml4: w.pml4 && w.pml4.val ? '0x' + w.pml4.val.toString(16) : null,
      pdpt: w.pdpt && w.pdpt.val ? '0x' + w.pdpt.val.toString(16) : null,
      pd: w.pd && w.pd.val ? '0x' + w.pd.val.toString(16) : null,
      pt: w.pt && w.pt.val ? '0x' + w.pt.val.toString(16) : null }, null, 0));
    for (const cand of [0xcdd00000n, 0xce000000n, 0xcdd0000n, 0xce00000n]) {
      const w2 = await walk(s, BigInt(r.CR3), cand);
      const ok = w2.pml4 && w2.pml4.val && (w2.pml4.val & 1n) !== 0n;
      console.log('KERNELMAP 0x' + cand.toString(16) + ': pml4=' + (ok ? 'PRESENT' : 'absent'));
    }
  }
  if (r.RSP) {
    console.log('=== scan ret-addrs around RSP+0x6038 (remove_node frame) ===');
    const start = r.RSP + 0x5f00;
    for (let i = 0; i < 48; i++) {
      const a = start + i * 8;
      const v = await xp(s, a);
      const val = v.val;
      if (val && val >= 0xce00000n && val < 0xce60000n) {
        console.log('RET? 0x' + a.toString(16) + ' = 0x' + val.toString(16) + '  (offset 0x' + (val - 0xce00000n).toString(16) + ')');
      }
    }
    console.log('=== raw dump RSP+0x6000..+0x6100 ===');
    for (let i = 0; i < 16; i++) {
      const a = r.RSP + 0x6000 + i * 8;
      const v = await xp(s, a);
      console.log('0x' + a.toString(16) + ': ' + ((v.raw || '').trim()));
    }
  }
  await sleep(5000);
  console.log('=== snapshot 2 (5s later) ===');
  const raw = await send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'info registers' } });
  console.log('RAW info registers:\n' + (typeof raw.return === 'string' ? raw.return : JSON.stringify(raw.return)));
  r = await regs(s);
  console.log('SNAP2 RIP=%s RSP=%s CR2=%s CR3=%s RFL=%s',
    r.RIP ? '0x' + r.RIP.toString(16) : '?',
    r.RSP ? '0x' + r.RSP.toString(16) : '?',
    r.CR2 ? '0x' + r.CR2.toString(16) : '?',
    r.CR3 ? '0x' + r.CR3.toString(16) : '?',
    r.RFL ? '0x' + r.RFL.toString(16) : '?');
  qemu.kill();
  await sleep(1500);
  console.log('=== LOG tail ===');
  console.log(serial().split('\n').filter(l => l.length).slice(-60).join('\n'));
  process.exit(0);
})().catch(e => { console.error(e); qemu.kill(); process.exit(1); });
