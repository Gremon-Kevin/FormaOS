// TCP serial-driven smoke: boot + login + run each test binary over TCP serial.
// QEMU: -serial tcp:127.0.0.1:4555,server=on,nowait  (binary transparent, no stdio echo)
const { spawn } = require('child_process');
const net = require('net');
const path = require('path');

const ROOT = 'D:/formasrc';
const QEMU = process.env.QEMU || 'qemu-system-x86_64';
const UEFI_DIR = path.join(ROOT, 'boot', 'forma-boot');
const OVMF = path.join(UEFI_DIR, 'ovmf', 'OVMF.fd');
const ESP = path.join(UEFI_DIR, 'esp').replace(/\\/g, '/');
const PORT = 4555;

const args = [
  '-machine', 'q35',
  '-drive', `if=pflash,format=raw,readonly=on,file=${OVMF}`,
  '-device', 'ich9-ahci,id=ahci',
  '-drive', `id=root,file=${ROOT}/disk.img,format=raw,if=none`,
  '-device', 'ide-hd,drive=root,bus=ahci.0',
  '-drive', `id=esp,file=fat:rw:${ESP},format=raw,if=none`,
  '-device', 'qemu-xhci,id=xhci',
  '-device', 'usb-storage,drive=esp,bus=xhci.0',
  '-vga', 'std',
  '-m', '1G',
  '-smp', '2',
  '-display', 'none',
  '-no-reboot', '-no-shutdown',
  '-serial', `tcp:127.0.0.1:${PORT},server=on,nowait`,
  '-monitor', 'none',
];

const proc = spawn(QEMU, args, { stdio: 'ignore' });
let out = '';
let sock = null;
const waitMs = ms => new Promise(r => setTimeout(r, ms));

function connectSerial() {
  return new Promise((resolve, reject) => {
    const deadline = Date.now() + 30000;
    const tryOnce = () => {
      const s = net.connect(PORT, '127.0.0.1');
      s.on('connect', () => { sock = s; s.setNoDelay(true); resolve(s); });
      s.on('error', () => { s.destroy(); if (Date.now() > deadline) reject(new Error('cannot connect serial tcp')); else setTimeout(tryOnce, 500); });
    };
    tryOnce();
  });
}

function waitFor(needle, timeoutMs) {
  return new Promise((resolve, reject) => {
    const deadline = Date.now() + timeoutMs;
    const iv = setInterval(() => {
      if (out.includes(needle)) { clearInterval(iv); resolve(out); }
      else if (Date.now() > deadline) { clearInterval(iv); reject(new Error('timeout waiting for ' + JSON.stringify(needle) + '\n--- tail ---\n' + out.slice(-1500))); }
    }, 200);
  });
}

async function sendLine(line) {
  await waitMs(120);
  sock.write(Buffer.from(line + '\r', 'ascii'));
}

const PROGRAMS = [
  'stdhello', 'hello', 'stdthread', 'stdtest', 'forktest', 'sigtest', 'shmstress',
  'rtstress', 'schedstress', 'timerfdtest', 'lockstress',
  'pagestress', 'ptracestress', 'ringstress', 'ipctest', 'dsm_list', 'devfstest',
  'ptystress', 'schedprobe', 'swapstress', 'aslrprobe', 'edit', 'isotest',
  'killtest', 'ps', 'fpstress', 'sleep', 'dynprog', 'dynerror', 'dynlargeimage', 'dynlargesymbols',
];

async function main() {
  await connectSerial();
  sock.on('data', d => { out += d.toString('latin1'); });

  console.log('== waiting for login prompt ==');
  await waitFor('FormaOS login:', 120000);
  await sendLine('root');
  await waitFor('Password:', 25000);
  await sendLine('root');
  console.log('== waiting for shell prompt ==');
  await waitFor('$', 60000);
  console.log('== logged in ==');
  await waitMs(500);
  out = '';

  for (const prog of PROGRAMS) {
    console.log('\n[RUN] ' + prog);
    out = '';
    await sendLine(prog);
    const deadline = Date.now() + 60000;
    let finished = false;
    while (Date.now() < deadline) {
      const tail = out.replace(/\r/g, '\n');
      if (/\$\s*$/.test(tail)) { finished = true; break; }
      await waitMs(250);
    }
    if (!finished) { console.log('[HANG?] no prompt within 60s, tail:\n' + out.slice(-1500)); }
    else {
      const lines = out.replace(/\r/g, '\n').split('\n').filter(l => l.trim());
      console.log(lines.slice(0, 12).map(l => '  | ' + l).join('\n'));
      if (lines.length > 12) console.log('  | ... (' + (lines.length - 12) + ' more)');
    }
  }

  console.log('\n== all programs attempted ==');
  proc.kill();
  process.exit(0);
}

main().catch(e => { console.error('FATAL: ' + e.message); proc.kill(); process.exit(2); });
