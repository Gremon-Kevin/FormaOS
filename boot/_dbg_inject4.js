const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = 'D:/formasrc/boot/_dbg_hello5.log';
const REG = 'D:/formasrc/boot/_dbg_regs.txt';
try { fs.unlinkSync(LOG); } catch {}
try { fs.unlinkSync(REG); } catch {}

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
const send = (s, o) => s.write(JSON.stringify(o) + '\n');
async function key(s, combo) {
  const keys = combo.split('+').map(k => ({ type: 'qcode', data: k }));
  send(s, { execute: 'send-key', arguments: { keys } });
  await sleep(50);
}
async function type(s, str) { for (const ch of str) { const k = keysFor(ch); if (k) await key(s, k[0]); } }
async function line(s, str) { await type(s, str); await key(s, 'ret'); }
const serial = () => { try { return fs.readFileSync(LOG, 'utf8'); } catch { return ''; } };
const tail = n => serial().split('\n').filter(l => l.trim().length).slice(-n).join('\n');

(async () => {
  const s = await connect(55999, 60);
  let buf = '';
  s.on('data', d => { buf += d.toString(); });
  send(s, { execute: 'qmp_capabilities' });
  await sleep(300);
  const deadline = Date.now() + 90000;
  while (Date.now() < deadline) {
    if (serial().includes('FormaOS login:')) break;
    await sleep(300);
  }
  await sleep(4000);
  await line(s, 'root'); await sleep(500);
  await line(s, 'root'); await sleep(3000);
  if (!serial().includes('FormaOS shell')) { console.log('login failed'); qemu.kill(); process.exit(0); }
  console.log('--- shell up, run hello ---');
  await line(s, 'hello');
  await sleep(20000);
  console.log('--- tail ---\n' + tail(6));
  // HMP commands: info registers + info cpus + info status
  buf = '';
  send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'info registers' } });
  await sleep(1200);
  fs.writeFileSync(REG, '=== info registers ===\n' + buf);
  buf = '';
  send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'info cpus' } });
  await sleep(1200);
  fs.appendFileSync(REG, '\n=== info cpus ===\n' + buf);
  buf = '';
  send(s, { execute: 'human-monitor-command', arguments: { 'command-line': 'info status' } });
  await sleep(1200);
  fs.appendFileSync(REG, '\n=== info status ===\n' + buf);
  try { send(s, { execute: 'quit' }); } catch {}
  qemu.kill();
  process.exit(0);
})().catch(e => { console.error(e); qemu.kill(); process.exit(1); });
