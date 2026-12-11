// boot/test/cases/sudoprobe.js - fsmod/sptest failure site flight recorder capture (temporary diagnostics)
const { Vm, sleep, waitPrompt } = require('../testlib');
const fs = require('fs');
const path = require('path');
// 测试取证产物目录跟随仓库位置，禁止写死 D:/formasrc 这类机器路径。
const FIXTURES = path.join(__dirname, '..', 'fixtures');
const fixture = (...parts) => path.join(FIXTURES, ...parts).replace(/\\/g, '/');


const DUMP_ADDR = 0xce91000, DUMP_SIZE = 0x580000; // kernel image region

function decode(buf) {
  const events = [];
  for (let i = 0; i < 341; i++) {
    const off = i * 24;
    const seq = Number(buf.readBigUInt64LE(off));
    const code = Number(buf.readBigUInt64LE(off + 8) & 0xFFn);
    const arg = buf.readBigUInt64LE(off + 16).toString();
    if (seq !== 0 || code !== 0) events.push({ seq, code, arg });
  }
  events.sort((a, b) => a.seq - b.seq);
  return events;
}

function findRing(buf) {
  // find 20 consecutive slots with seq strictly increasing (anti-false-positive)
  const RUN = 20;
  for (let off = 0; off + RUN * 24 <= buf.length; off += 8) {
    let prev = buf.readBigUInt64LE(off);
    if (prev === 0n) continue;
    let ok = true;
    for (let k = 1; k < RUN; k++) {
      const s = buf.readBigUInt64LE(off + k * 24);
      if (s !== prev + 1n) { ok = false; break; }
      prev = s;
    }
    if (ok) return off;
  }
  return -1;
}

module.exports = {
  name: 'sudoprobe',
  desc: 'fsmod/sptest failure site flight recorder capture (temporary diagnostics)',
  async run() {
    const vm = new Vm({ reuse: false });
    await vm.start();
    const before = await vm.vga();
    const beforeSerial = vm.serial();
    await vm.type('fsmod');
    await vm.key('ret');
    let hung = false;
    try {
      await waitPrompt(vm, 60000, { text: before.text, serial: beforeSerial });
    } catch { hung = true; }
    try { fs.unlinkSync(fixture('flight_full.bin')); } catch {}
    vm.sock.write(JSON.stringify({
      execute: 'pmemsave',
      arguments: { val: DUMP_ADDR, size: DUMP_SIZE, filename: fixture('flight_full.bin') },
    }) + '\n');
    await sleep(2500);
    const dump = fs.readFileSync(fixture('flight_full.bin'));
    const ringOff = findRing(dump);
    console.log('=== ring at offset ' + ringOff + ' (hung=' + hung + ') ===');
    if (ringOff < 0) { await vm.stop(); return; }
    const events = decode(dump.slice(ringOff, ringOff + 8192));
    const names = { 1: 'deliver', 2: 'armed', 3: 'poll-block', 4: 'port-write', 5: 'port-wake', 6: 'activate', 7: 'switch', 8: 'exit', 9: 'restore-count', 10: 'restore-block', 11: 'cow-append' };
    for (const e of events.slice(-45)) {
      console.log('[' + String(e.seq).padStart(7) + '] ' + (names[e.code] || 'c' + e.code) + ' arg=' + e.arg);
    }
    await vm.stop();
  },
};
