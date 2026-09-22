// boot/_serial_run.js — 串口直跑用户态测试程序（不走 testlib 的 waitPrompt 限制）
// 用法: node boot/_serial_run.js <prog1> <prog2> ...   (默认全部)
const { spawn } = require('child_process');
const net = require('net');
const fs = require('fs');

const LOG = process.env.SR_LOG || 'D:/formasrc/boot/_serial_run.log';
try { fs.unlinkSync(LOG); } catch {}

const KEYMAP = { ' ': 'spc', '\n': 'ret', '\t': 'tab', '/': 'slash', '.': 'dot', '-': 'minus', '_': 'shift+minus', ':': 'shift+semicolon' };
function keysFor(ch) {
  if (ch >= 'a' && ch <= 'z') return [ch];
  if (ch >= 'A' && ch <= 'Z') return ['shift+' + ch.toLowerCase()];
  if (ch >= '0' && ch <= '9') return [ch];
  if (KEYMAP[ch]) return [KEYMAP[ch]];
  return null;
}

const PROGS = process.argv.slice(2).length ? process.argv.slice(2) : [
  'aslrprobe','dynprog','forktest','hello','isotest','dynlargeimage','dynlargesymbols',
  'lockstress','pagestress','stdtest','ptracestress','rtstress','schedstress','shmstress',
  'sigtest','stdhello','stdthread','permtest'
];
const PER_PROG_MS = 240000; // 每个程序最长等待

const qemu = spawn('qemu-system-x86_64', [
  '-machine','q35',
  '-drive','if=pflash,format=raw,readonly=on,file=D:/formasrc/boot/forma-boot/ovmf/OVMF.fd',
  '-device','ich9-ahci,id=ahci',
  '-drive','id=root,file=' + (process.env.SR_DISK || 'D:/formasrc/disk.img') + ',format=raw,if=none',
  '-device','ide-hd,drive=root,bus=ahci.0',
  '-drive','id=esp,file=fat:rw:' + (process.env.SR_ESP || 'boot/forma-boot/esp') + ',format=raw,if=none',
  '-device','qemu-xhci,id=xhci',
  '-device','usb-storage,drive=esp,bus=xhci.0',
  '-vga','std','-m','512M','-smp','4',
  '-display','none','-no-reboot','-no-shutdown',
  '-serial',`file:${LOG}`,
  '-qmp','tcp:127.0.0.1:' + (process.env.SR_QMP || '55999') + ',server,nowait',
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
  await sleep(40);
}
async function type(s, str) {
  for (const ch of str) {
    const k = keysFor(ch);
    if (k) await key(s, k[0]);
    // Let the tty consume each key while boot/login output drains.
    await sleep(80);
  }
}
async function line(s, str) { await type(s, str); await key(s, 'ret'); }
const serial = () => { try { return fs.readFileSync(LOG, 'utf8'); } catch { return ''; } };

(async () => {
  const s = await connect(parseInt(process.env.SR_QMP || '55999'), 80);
  s.on('data', b => onData(s, b));
  await send(s, { execute: 'qmp_capabilities' });

  console.log('[serial] waiting for login prompt...');
  const dl = Date.now() + 180000;
  while (Date.now() < dl) { if (serial().includes('FormaOS login:')) break; await sleep(500); }
  if (!serial().includes('FormaOS login:')) { console.log('FATAL: no login prompt'); qemu.kill(); process.exit(1); }
  console.log('[serial] login prompt reached');
  await line(s, 'root');
  const passwordDl = Date.now() + 10000;
  while (Date.now() < passwordDl) {
    if (serial().includes('Password:')) break;
    await sleep(100);
  }
  await line(s, 'root');
  const dl2 = Date.now() + 60000;
  while (Date.now() < dl2) { if (serial().includes(']$')) break; await sleep(500); }
  console.log('[serial] shell ready');
  await sleep(3000);

  for (const prog of PROGS) {
    const base = serial().length;
    await line(s, prog);
    const t0 = Date.now();
    let status = 'TIMEOUT';
    while (Date.now() - t0 < PER_PROG_MS) {
      await sleep(4000);
      const seg = serial().slice(base);
      if (/\bPASS\b/.test(seg) && !/\bFAIL\b/.test(seg) || /\[.*\] PASS/.test(seg)) { status = 'PASS'; break; }
      if (/\[.*\] FAIL/.test(seg) || /Login incorrect|KERNEL PANIC|KERNEL EXCEPTION/.test(seg)) { status = 'FAIL'; break; }
    }
    const seg = serial().slice(base).split('\n').filter(l => l.trim()).slice(-6).join(' | ');
    console.log(`[${status}] ${prog} (${Math.round((Date.now()-t0)/1000)}s): ${seg}`);
    // 回到 shell：若程序已结束会回到 prompt；等 3s 让输出稳定
    await sleep(3000);
    const lastLen = serial().length;
    const t1 = Date.now();
    while (Date.now() - t1 < 30000) {
      if (serial().length > lastLen) break;
      await sleep(1000);
    }
    // 若 shell 无响应（程序卡住），发几次回车尝试恢复
    if (Date.now() - t1 >= 30000) { await key(s, 'ret'); await sleep(1500); }
  }
  qemu.kill();
  await sleep(1200);
  console.log('=== done ===');
  process.exit(0);
})().catch(e => { console.error(e); qemu.kill(); process.exit(1); });
