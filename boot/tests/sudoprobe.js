// boot/tests/sudoprobe.js — sudo 场景 + 冻结后飞行记录器抓取(临时诊断)
const { Vm, sleep, waitPrompt } = require('../testlib');
const fs = require('fs');
const path = require('path');

const RING_ADDR = 0x3a2d00; // nm kernel.elf | grep FLIGHT_RING
const RING_SIZE = 8192; // 341 slots × 3 × 8,向上对齐

module.exports = {
  name: 'sudoprobe',
  desc: 'sudo 场景 + 冻结后飞行记录器解码',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('sudo cat /Config/accounts/passwd');
    await vm.key('ret');
    let hung = false;
    try {
      await waitPrompt(vm, 60000, { text: before.text, serial: beforeSerial });
    } catch {
      hung = true;
      console.log('>>> WEDGE CONFIRMED (prompt timeout)');
    }
    // 抓飞行记录器
    const flightPath = 'D:/formasrc/boot/flight.bin';
    try { fs.unlinkSync(flightPath); } catch {}
    vm.sock.write(JSON.stringify({
      execute: 'pmemsave',
      arguments: { val: RING_ADDR, size: RING_SIZE, filename: flightPath.replace(/\//g, '\\') },
    }) + '\n');
    await sleep(1500);
    // 解码:每槽 3 字 LE:seq, code, arg
    const buf = fs.readFileSync(flightPath);
    const events = [];
    for (let i = 0; i < 341; i++) {
      const off = i * 24;
      const seq = buf.readBigUInt64LE(off);
      const code = buf.readBigUInt64LE(off + 8) & 0xFF;
      const arg = buf.readBigUInt64LE(off + 16);
      if (seq !== 0n || code !== 0n) events.push({ seq: Number(seq), code: Number(code), arg });
    }
    events.sort((a, b) => a.seq - b.seq);
    const names = {
      1: 'SIGCHLD deliver',
      2: 'handler armed',
      3: 'poll block',
      4: 'port write',
      5: 'port wake',
      6: 'thread activate',
      7: 'switch from->to',
      8: 'thread exit',
    };
    console.log(`=== FLIGHT ${hung ? '(WEDGED)' : '(ok)'} events=${events.length} ===`);
    const tail = hung ? events.slice(-60) : events.slice(-20);
    for (const e of tail) {
      const pidA = Number((e.arg >> 32) & 0xFFFF);
      const pidB = Number(e.arg & 0xFFFF);
      const len = Number(e.arg & 0xFFFFFFFF);
      const extra = e.code === 7 ? ` from=${pidB} to=${pidA}`
        : e.code === 4 ? ` port=${pidA} len=${len}`
        : ` pid=${Number(e.arg & 0xFFFFFFFF)}`;
      console.log(`[${String(e.seq).padStart(8)}] ${names[e.code] || 'code ' + e.code}${extra}`);
    }
    await vm.stop();
    if (hung) throw new Error('wedge reproduced');
  },
};
