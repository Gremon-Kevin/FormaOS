const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = 'D:/formasrc/boot/_dbg_dlsym.log';
try { fs.unlinkSync(LOG); } catch {}

const KEYMAP = { ' ': 'spc', '\n': 'ret', '\t': 'tab', '/': 'slash', '.': 'dot', '-': 'minus', '_': 'shift+minus', ':': 'shift+semicolon' };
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

(async () => {
  const s = await connect(55999, 60);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });

  const dl1 = Date.now() + 120000;
  while (Date.now() < dl1) { if (serial().includes('FormaOS login:')) break; await sleep(300); }
  if (!serial().includes('FormaOS login:')) { console.log('FAIL: no login prompt'); qemu.kill(); process.exit(1); }
  console.log('login prompt reached');

  await line(s, 'root'); await sleep(400);
  await line(s, 'root'); await sleep(3000);
  if (serial().includes('Login incorrect')) { console.log('LOGIN FAILED'); qemu.kill(); process.exit(2); }
  console.log('login ok, running dynlargesymbols');
  await line(s, 'dynlargesymbols');

  const t0 = Date.now();
  let lastLen = 0;
  while (Date.now() - t0 < 90000) {
    await sleep(5000);
    const st = serial();
    const tail = st.split('\n').filter(l => l.length).slice(-4).join(' | ');
    console.log('T+' + Math.round((Date.now() - t0) / 1000) + 's: ' + tail);
    if (st.includes('[dynlargesymbols] PASS') || st.includes('[dynlargesymbols] FAIL')) break;
    if (st.length === lastLen) console.log('  (no new output)');
    lastLen = st.length;
  }
  qemu.kill();
  await sleep(1500);
  console.log('=== LOG tail ===');
  console.log(serial().split('\n').filter(l => l.length).slice(-50).join('\n'));
  process.exit(0);
})().catch(e => { console.error(e); qemu.kill(); process.exit(1); });
