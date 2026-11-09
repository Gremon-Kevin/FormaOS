// _diag2.js — boot an existing disk once, capture mount reads and serial tail.
const { Vm, sleep, resetAllVms } = require('./testlib');
const fs = require('fs');
const path = require('path');

const disk = process.argv[2];
if (!disk || !fs.existsSync(disk)) { console.error('usage: _diag2.js <disk>'); process.exit(2); }

(async () => {
  const vm = new Vm({ disk, reuse: false, authenticate: false });
  await vm.start();
  const end = Date.now() + 300000;
  let state = 'timeout';
  while (Date.now() < end) {
    const s = vm.serial();
    if (s.includes('init not found')) { state = 'init-not-found'; break; }
    if (s.includes('FormaOS login:')) { state = 'login'; break; }
    await sleep(200);
  }
  console.log('state:', state);
  const ser = vm.serial();
  const m = ser.match(/\[FLIGHT\] ring phys=0x([0-9a-fA-F]+)/);
  if (m) {
    const dump = await vm.pmem(parseInt(m[1], 16), 16384 * 24);
    const recs = [];
    for (let i = 0; i < 16384; i++) {
      const o = i * 24;
      const seq = dump.readBigUInt64LE(o);
      if (seq === 0n) continue;
      recs.push({ seq: Number(seq), code: Number(dump.readBigUInt64LE(o + 8)), arg: dump.readBigUInt64LE(o + 16) });
    }
    recs.sort((a,b)=>a.seq-b.seq);
    const out = [];
    for (const e of recs) {
      if (e.code === 70) out.push(`READ #${Number(e.arg & 0xFFFFFFFFn)}`);
      else if (e.code === 71) out.push(`  first8=0x${e.arg.toString(16)}`);
      else if (e.code === 81) out.push(`  hash=0x${e.arg.toString(16)}`);
      else if (e.code === 72) out.push(`  gen=${e.arg}`);
      else if (e.code === 73) out.push(`  tree=0x${e.arg.toString(16)}`);
      else if (e.code === 60 || e.code === 61 || e.code === 80) out.push(`  W ${e.code}=0x${e.arg.toString(16)}`);
    }
    fs.writeFileSync(path.join(__dirname, 'fixtures', '_diag2_flight.log'), out.join('\n'));
    console.log('mount events:', out.length);
    const idx = out.findIndex(l => l.startsWith('READ #'));
    console.log(out.slice(-80).join('\n'));
  } else console.log('no flight ring');
  console.log('--- serial tail ---');
  console.log(ser.slice(-4000));
  vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
  await sleep(3000);
  try { vm.proc.kill(); } catch {}
  await resetAllVms();
})();
