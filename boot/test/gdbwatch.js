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
  const rd64 = async (addr) => {
    // m<addr>,<len>：长度 0x20 = 4 个 qword。
    const hex = await rsp.send(`m${addr.toString(16)},20`);
    if (!/^[0-9a-f]{64}$/i.test(hex)) return null;
    const out = [];
    for (let i = 0; i < 4; i++) {
      let v = 0n;
      for (let b = 7; b >= 0; b--) v = (v << 8n) | BigInt(parseInt(hex.slice(i * 16 + b * 2, i * 16 + b * 2 + 2), 16));
      out.push(v);
    }
    return out;
  };
  for (;;) {
    const payload = await new Promise((res) => { rsp.waiter = res; });
    if (!payload.startsWith('T') && !payload.startsWith('S')) { note('stop: ' + payload); continue; }
    // 关键：T 包里的 thread:<id> 才是**触发**这次 stop 的 vCPU。不选它，
    // 'g' 拿到的是 QEMU 当前选中的 CPU（默认 cpu0）；SMP 下写者可能在其
    // 它核上，rip/rdi 会张冠李戴。QEMU 11.0.3 实测这里不带 thread:（tid=?），
    // 那就只能读到当前核——至少在带的时候按它选，并在行里留痕。
    // 同时读回被监视窗口的内容：同一地址先后被两条路径写时，能把
    // "写入值" 和 "写者 rip" 对上（本次现场：窗口里出现后来变成野跳
    // RIP 的那个用户态地址）。
    const tid = (payload.match(/thread:([0-9a-f]+)/i) || [])[1];
    if (tid) await rsp.send('Hg' + tid);
    const g = await rsp.send('g');
    const r = parseRegs(g);
    const mem = await rd64(base);
    hits++;
    const vals = mem ? mem.map((v) => '0x' + v.toString(16)).join('/') : '??';
    const line = `hit#${hits} tid=${tid || '?'} rip=0x${r.rip.toString(16)} rsp=0x${r.rsp.toString(16)} ` +
      `rdi=0x${(r.rdi || 0n).toString(16)} rsi=0x${(r.rsi || 0n).toString(16)} ` +
      `rdx=0x${(r.rdx || 0n).toString(16)} rcx=0x${(r.rcx || 0n).toString(16)} ` +
      `mem=${vals}`;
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
