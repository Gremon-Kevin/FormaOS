// TCP serial: run a single program with long timeout
const { spawn } = require('child_process');
const net = require('net');
const path = require('path');

const ROOT = 'D:/formasrc';
const QEMU = process.env.QEMU || 'qemu-system-x86_64';
const UEFI_DIR = path.join(ROOT, 'boot', 'forma-boot');
const OVMF = path.join(UEFI_DIR, 'ovmf', 'OVMF.fd');
const ESP = path.join(UEFI_DIR, 'esp').replace(/\\/g, '/');
const PORT = 4556;
const PROG = process.argv[2] || 'swapstress';
const TIMEOUT = parseInt(process.env.TIMEOUT || '240000', 10);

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
      s.on('error', () => { s.destroy(); if (Date.now() > deadline) reject(new Error('cannot connect')); else setTimeout(tryOnce, 500); });
    };
    tryOnce();
  });
}
function waitFor(needle, timeoutMs) {
  return new Promise((resolve, reject) => {
    const deadline = Date.now() + timeoutMs;
    const iv = setInterval(() => {
      if (out.includes(needle)) { clearInterval(iv); resolve(out); }
      else if (Date.now() > deadline) { clearInterval(iv); reject(new Error('timeout: ' + needle)); }
    }, 200);
  });
}
async function sendLine(line) { await waitMs(150); sock.write(Buffer.from(line + '\r', 'ascii')); }

async function main() {
  await connectSerial();
  sock.on('data', d => { out += d.toString('latin1'); });
  await waitFor('FormaOS login:', 120000);
  await sendLine('root');
  await waitFor('Password:', 40000);
  await sendLine('root');
  await waitFor('$', 120000);
  await waitMs(300);
  out = '';
  console.log('== running ' + PROG + ' (timeout ' + TIMEOUT + 'ms) ==');
  await sendLine(PROG);
  try {
    await waitFor('$', TIMEOUT);
    console.log('== prompt returned ==');
  } catch (e) {
    console.log('== TIMEOUT (no prompt) ==');
  }
  console.log('--- output ---');
  console.log(out.replace(/\r/g, '\n').slice(-6000));
  proc.kill();
  process.exit(0);
}
main().catch(e => { console.error('FATAL: ' + e.message); proc.kill(); process.exit(2); });
