// _diag.js — phase 1 under current env, dump write trace and keep the disk.
const { Vm, sleep, resetAllVms } = require('./testlib');
const fs = require('fs');
const path = require('path');
const os = require('os');

const SOURCE_DISK = path.resolve(__dirname, '..', '..', 'disk.img');
const tempDisk = path.join(os.tmpdir(), `forma-diag-${process.pid}.img`);
fs.copyFileSync(SOURCE_DISK, tempDisk);
console.log('work disk', tempDisk);

const waitSerial = async (vm, needle, ms) => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (vm.serial().includes(needle)) return true;
    await sleep(200);
  }
  return false;
};

(async () => {
  const vm = new Vm({ disk: tempDisk, reuse: false, authenticate: false });
  await vm.start();
  const reached = await waitSerial(vm, 'FormaOS login:', 180000);
  const ser = vm.serial();
  console.log('reached login', reached);
  const m = ser.match(/\[FLIGHT\] ring phys=0x([0-9a-fA-F]+)/);
  if (!m) { console.log(ser.slice(-3000)); process.exit(1); }
  const ringBase = parseInt(m[1], 16);
  const dump = await vm.pmem(ringBase, 16384 * 24);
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
    if (e.code >= 50) out.push(`${e.seq}\t${e.code}\t0x${e.arg.toString(16)}`);
  }
  fs.writeFileSync(path.join(__dirname, 'fixtures', '_diag_flight.log'), out.join('\n'));
  // serial NVMEw lines
  const nv = ser.split(/\r?\n/).filter(l => l.includes('[NVMEw]') || l.includes('[NVME]'));
  fs.writeFileSync(path.join(__dirname, 'fixtures', '_diag_nvme.log'), nv.join('\n'));
  console.log('flight events >=50:', out.length, 'nvme lines:', nv.length);
  console.log('last 40 flight:'); console.log(out.slice(-40).join('\n'));
  console.log('nvme tail:'); console.log(nv.slice(-20).join('\n'));
  vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
  await sleep(3000);
  try { vm.proc.kill(); } catch {}
  await resetAllVms();
  console.log('kept', tempDisk);
})();
