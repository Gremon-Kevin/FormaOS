#!/usr/bin/env node
'use strict';
// Temporary serial probe: boot FormaOS headless, log in over the first serial
// port, run a command, capture output and any kernel exception. Usage:
//   node boot/test/serial_probe.js [--cmd "ls"] [--timeout 25] [--gpu] [--raw]
// Raw mode skips auto-login/command automation and just streams.
const cp = require('child_process');
const net = require('net');
const path = require('path');

const ROOT = path.resolve(__dirname, '..', '..');
const argv = process.argv.slice(2);
function opt(name, def) {
  const i = argv.indexOf(name);
  return i >= 0 ? argv[i + 1] : def;
}
const CMD = opt('--cmd', 'ls');
const CMDS = (opt('--cmds', CMD)).split(';;').map((s) => s.trim()).filter(Boolean);
const DRAIN_MS = parseInt(opt('--drain', '6'), 10) * 1000;
const SEND_GAP_MS = 1000;
const PASS = opt('--password', 'root');
const TIMEOUT = parseInt(opt('--timeout', '25'), 10) * 1000;
const GPU = argv.includes('--gpu');
const RAW = argv.includes('--raw');
const SERIAL_PORT = 5555;
const QMP_PORT = 5556;

const qemuArgs = [
  '-machine', 'q35', '-m', '512M', '-smp', '4',
  '-drive', 'if=pflash,format=raw,readonly=on,file=' + path.join(ROOT, 'third_party/ovmf/OVMF.fd'),
  '-device', 'ich9-ahci,id=ahci',
  '-drive', 'id=root,file=' + path.join(ROOT, 'disk.img') + ',format=raw,if=none',
  '-device', 'ide-hd,drive=root,bus=ahci.0',
  '-drive', 'id=esp,file=fat:rw:' + path.join(ROOT, 'boot/loader/esp') + ',format=raw,if=none',
  '-device', 'qemu-xhci,id=xhci',
  '-device', 'usb-storage,drive=esp,bus=xhci.0',
];
if (GPU) {
  qemuArgs.push('-device', 'virtio-gpu-pci,id=gpu0', '-vga', 'none');
} else {
  qemuArgs.push('-vga', 'none');
}
qemuArgs.push(
  '-display', 'none',
  '-chardev', `socket,id=s0,host=127.0.0.1,port=${SERIAL_PORT},server=on,wait=off`,
  '-serial', 'chardev:s0',
  '-qmp', `tcp:127.0.0.1:${QMP_PORT},server,nowait`,
);

const qemu = cp.spawn('qemu-system-x86_64', qemuArgs, { cwd: ROOT });
qemu.stderr.on('data', (b) => process.stdout.write('[qemu] ' + b.toString()));
qemu.stdout.on('data', (b) => process.stdout.write('[qemu-out] ' + b.toString()));
let out = Buffer.alloc(0);
let stage = 'boot';
let sentLogin = false, sentPass = false;
let cmdIndex = 0, lastSendAt = 0, draining = false;
let crashed = false;

function append(b) {
  out = Buffer.concat([out, b]);
  process.stdout.write(b);
  const s = b.toString('utf8');
  if (/KERNEL EXCEPTION|#PF|#GP|panic|SIGSEGV|crash dump/i.test(s)) crashed = true;
}

function send(sock, data) {
  sock.write(data);
  process.stdout.write('\n<<< SEND ' + JSON.stringify(data) + ' >>>\n');
}

function qmpQuit() {
  const q = net.connect(QMP_PORT, '127.0.0.1', () => {
    q.on('data', (d) => {
      if (d.toString().includes('QMP')) q.write(JSON.stringify({ execute: 'qmp_capabilities' }) + '\r\n');
      else if (d.toString().includes('return')) { q.write(JSON.stringify({ execute: 'quit' }) + '\r\n'); }
    });
  });
  q.on('error', () => { try { qemu.kill(); } catch (_) {} });
  setTimeout(() => { try { qemu.kill(); } catch (_) {} process.exit(crashed ? 2 : 0); }, 1500).unref();
}

const deadline = setTimeout(() => {
  process.stdout.write('\n<<< TIMEOUT, shutting down >>>\n');
  qmpQuit();
}, TIMEOUT);
deadline.unref();

qemu.on('error', (e) => { console.error('qemu spawn error:', e.message); process.exit(1); });
qemu.on('exit', () => { clearTimeout(deadline); process.exit(crashed ? 2 : 0); });

let sock = null;
function connectSerial(retries) {
  const s = net.connect(SERIAL_PORT, '127.0.0.1');
  s.once('connect', () => {
    sock = s;
    process.stdout.write('<<< serial connected >>>\n');
    s.on('data', onSerialData);
  });
  s.once('error', (e) => {
    if (retries > 0) setTimeout(() => connectSerial(retries - 1), 300);
    else console.error('serial error:', e.message);
  });
}
function onSerialData(b) {
  append(b);
  if (RAW) return;
  const text = out.toString('utf8');
  if (stage === 'boot' && /login:/i.test(text) && !sentLogin) {
    sentLogin = true; stage = 'password';
    setTimeout(() => send(sock, 'root\r'), 200);
  } else if (stage === 'password' && /password:/i.test(text) && !sentPass) {
    sentPass = true; stage = 'prompt';
    setTimeout(() => send(sock, PASS + '\r'), 200);
  } else if (stage === 'prompt' && /\]\$\s*$|#\s*$|\]\$\s*[\r\n]*$/m.test(text)) {
    const now = Date.now();
    if (cmdIndex < CMDS.length) {
      if (now - lastSendAt >= SEND_GAP_MS) {
        const c = CMDS[cmdIndex++];
        lastSendAt = now;
        setTimeout(() => send(sock, c + '\r'), 400);
      }
    } else if (!draining && now - lastSendAt >= DRAIN_MS) {
      draining = true;
      qmpQuit();
    }
  }
}
connectSerial(40);
