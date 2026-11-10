// 极简 GDB-RSP 客户端：用 QEMU 的 **TCG 写断点**（Z2，不碰 guest 的 DR 寄存器）
// 抓"谁往内核栈的 trap 帧里写东西"。
//
// 用法: node boot/test/gdbwatch.js <port> <addr-hex> [slots] [outfile]
// 前提: QEMU 以 `-S -gdb tcp::<port>` 启动（guest 暂停，等我们 `c`）。
const net = require('net');
const fs = require('fs');

const port = Number(process.argv[2] || 1234);
const base = BigInt('0x' + (process.argv[3] || 'ffff8000053a4ef8'));
const slots = Number(process.argv[4] || 4);
const outFile = process.argv[5] || 'boot/test/_gdbbits.log';
const MAX_HITS = Number(process.env.FORMA_GDB_MAX_HITS || 600);

const REGS = ['rax', 'rbx', 'rcx', 'rdx', 'rsi', 'rdi', 'rbp', 'rsp',
  'r8', 'r9', 'r10', 'r11', 'r12', 'r13', 'r14', 'r15', 'rip', 'eflags',
  'cs', 'ss', 'ds', 'es', 'fs', 'gs'];

function cksum(s) {
  let c = 0;
  for (const ch of s) c = (c + ch.charCodeAt(0)) & 0xff;
  return c.toString(16).padStart(2, '0');
}

class Rsp {
  constructor(sock) {
    this.sock = sock;
    this.buf = '';
    this.waiter = null;
    sock.on('data', (d) => {
      this.buf += d.toString('latin1');
      this.pump();
    });
  }
  pump() {
    for (;;) {
      const start = this.buf.indexOf('$');
      if (start < 0) return;
      const end = this.buf.indexOf('#', start);
      if (end < 0 || this.buf.length < end + 3) return;
      const payload = this.buf.slice(start + 1, end);
      this.buf = this.buf.slice(end + 3);
      this.sock.write('+');
      if (this.waiter) {
        const w = this.waiter;
        this.waiter = null;
        w(payload);
      }
    }
  }
  send(payload) {
    return new Promise((resolve) => {
      this.waiter = resolve;
      this.sock.write('$' + payload + '#' + cksum(payload));
    });
  }
  sendRaw(s) { this.sock.write(s); }
}

function parseRegs(hex) {
  const o = {};
  for (let i = 0; i < REGS.length; i++) {
    const chunk = hex.slice(i * 16, i * 16 + 16);
    if (chunk.length < 16) break;
    // little-endian byte order in the 'g' reply
    let v = 0n;
    for (let b = 7; b >= 0; b--) v = (v << 8n) | BigInt(parseInt(chunk.slice(b * 2, b * 2 + 2), 16));
    o[REGS[i]] = v;
  }
  return o;
}

(async () => {
  // QEMU 可能还没起：重试连接（最多 90 s）。
  let sock = null;
  for (let i = 0; i < 450; i++) {
    sock = await new Promise((res) => {
      const s = net.connect(port, '127.0.0.1');
      s.once('connect', () => res(s));
      s.once('error', () => { try { s.destroy(); } catch {} res(null); });
    });
    if (sock) break;
    await new Promise((r) => setTimeout(r, 200));
  }
  if (!sock) {
    fs.writeFileSync(outFile, 'error: cannot connect gdbstub\n');
    process.exit(1);
  }
  const rsp = new Rsp(sock);
  const log = fs.createWriteStream(outFile, { flags: 'w' });
  const note = (s) => { log.write(s + '\n'); };

  await rsp.send('qSupported:multiprocess+;swbreak+;hwbreak+');
  // 4 个 8 字节写断点，覆盖 trap 帧的判断区
  for (let i = 0; i < slots; i++) {
    const a = (base + BigInt(i * 8)).toString(16);
    const r = await rsp.send(`Z2,${a},8`);
    note(`arm Z2 ${a} -> ${r}`);
  }
  note('continue');
  rsp.sendRaw('$c#63');

  let hits = 0;
  let prev = '';
  for (;;) {
    const payload = await new Promise((res) => { rsp.waiter = res; });
    if (!payload.startsWith('T') && !payload.startsWith('S')) { note('stop: ' + payload); continue; }
    const g = await rsp.send('g');
    const r = parseRegs(g);
    hits++;
    const line = `hit#${hits} rip=0x${r.rip.toString(16)} rsp=0x${r.rsp.toString(16)} ` +
      `rdi=0x${(r.rdi || 0n).toString(16)} rsi=0x${(r.rsi || 0n).toString(16)} ` +
      `rdx=0x${(r.rdx || 0n).toString(16)} rcx=0x${(r.rcx || 0n).toString(16)}`;
    if (line !== prev) note(line);
    prev = line;
    rsp.sendRaw('$c#63');
    if (hits >= MAX_HITS) { note('max hits'); break; }
  }
  log.end();
  sock.destroy();
  process.exit(0);
})().catch((e) => {
  fs.appendFileSync(outFile, `error: ${e && e.message}\n`);
  process.exit(1);
});
