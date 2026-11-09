// _wanid2.js — second-boot-corruption 两阶段取证：
//   阶段1：干净 disk.img 启动到 login（init 写 /State/.bootready，破坏盘）。
//   阶段2：同一张盘再启动（第二次启动，mount 读到坏树），pmemsave 飞行环，
//          解码 mount 读轨迹（code 70/71），看 mount 选了哪个 header 副本、
//          root 指向的块是否被清零。
//
// 用法：node build.js && node boot/test/_wanid2.js
const { Vm, sleep, resetAllVms } = require('./testlib');
const fs = require('fs');
const path = require('path');
const os = require('os');

const SOURCE_DISK = path.resolve(__dirname, '..', '..', 'disk.img');
if (!fs.existsSync(SOURCE_DISK)) { console.error('缺少 disk.img：先 node build.js'); process.exit(2); }
const workDisk = path.join(os.tmpdir(), `forma-wanid2-${process.pid}.img`);
fs.copyFileSync(SOURCE_DISK, workDisk);

const waitSerial = async (vm, needle, ms) => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (vm.serial().includes(needle)) return true;
    await sleep(200);
  }
  return false;
};

const decodeMountReads = (dump) => {
  const recs = [];
  for (let i = 0; i < 16384; i++) {
    const o = i * 24;
    const seq = dump.readBigUInt64LE(o);
    if (seq === 0n) continue;
    const code = Number(dump.readBigUInt64LE(o + 8));
    const arg = dump.readBigUInt64LE(o + 16);
    recs.push({ seq: Number(seq), code, arg });
  }
  recs.sort((a, b) => a.seq - b.seq);
  console.log(`\n=== mount read trace (${recs.filter(r => r.code === 70 || r.code === 71).length / 2} reads) ===`);
  for (const e of recs) {
    if (e.code === 70) {
      const pid = Number(e.arg >> 32n);
      const blk = Number(e.arg & 0xFFFFFFFFn);
      console.log(`  MOUNT READ pid=${pid} block #${blk}`);
    } else if (e.code === 71) {
      let s = '';
      let v = e.arg;
      for (let i = 0; i < 8; i++) { const c = Number(v & 0xFFn); s += (c >= 0x20 && c < 0x7F) ? String.fromCharCode(c) : '.'; v >>= 8n; }
      console.log(`    first8=0x${e.arg.toString(16)} ("${s}")`);
    } else if (e.code === 81) {
      console.log(`    hash=0x${e.arg.toString(16)}`);
    } else if (e.code === 72) {
      console.log(`    generation=${e.arg}`);
    } else if (e.code === 73) {
      console.log(`    tree(root)=${e.arg}`);
    }
  }
};

(async () => {
  // ---- 阶段1：首次启动，破坏盘 ----
  console.log('=== 阶段1：首次启动（写 /State/.bootready，破坏盘）===');
  const vm1 = new Vm({ disk: workDisk, reuse: false, authenticate: false });
  await vm1.start();
  const reached1 = await waitSerial(vm1, 'FormaOS login:', 150000);
  console.log(`首次启动 reached login=${reached1}`);
  vm1.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
  await sleep(3000); try { vm1.proc.kill(); } catch {}
  await resetAllVms();

  if (!reached1) {
    console.log('!! 首次启动未到 login，无法进入阶段2');
    fs.rmSync(workDisk, { force: true });
    process.exit(1);
  }

  // ---- 阶段2：第二次启动，捕获 mount 读 ----
  console.log('\n=== 阶段2：第二次启动（同一张盘，捕获 mount 读）===');
  const vm2 = new Vm({ disk: workDisk, reuse: false, authenticate: false });
  await vm2.start();
  // mount 在启动早期；等 "init not found"（坏盘）或 "FormaOS login:"（意外正常）或超时
  const end = Date.now() + 120000;
  let phase2state = 'timeout';
  while (Date.now() < end) {
    const s = vm2.serial();
    if (s.includes('init not found')) { phase2state = 'init-not-found'; break; }
    if (s.includes('FormaOS login:')) { phase2state = 'login'; break; }
    await sleep(200);
  }
  console.log(`第二次启动结果: ${phase2state}`);
  const ser = vm2.serial();
  const m = ser.match(/\[FLIGHT\] ring phys=0x([0-9a-fA-F]+)/);
  if (!m) {
    console.log('!! 未找到 [FLIGHT] ring phys');
    console.log(ser.slice(-2000));
    vm2.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
    await sleep(3000); try { vm2.proc.kill(); } catch {}
    fs.rmSync(workDisk, { force: true });
    process.exit(1);
  }
  const ringBase = parseInt(m[1], 16);
  const dump = await vm2.pmem(ringBase, 16384 * 24);
  decodeMountReads(dump);
  fs.writeFileSync(path.join(__dirname, 'fixtures', '_wanid2.log'),
    Array.from({ length: 16384 }, (_, i) => {
      const o = i * 24;
      const seq = dump.readBigUInt64LE(o);
      if (seq === 0n) return null;
      return `${seq}\t${dump.readBigUInt64LE(o + 8)}\t0x${dump.readBigUInt64LE(o + 16).toString(16)}`;
    }).filter(Boolean).join('\n'));
  vm2.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
  await sleep(3000);
  try { vm2.proc.kill(); } catch {}
  fs.rmSync(workDisk, { force: true });
})();
