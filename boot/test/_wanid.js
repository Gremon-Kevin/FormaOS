// _wanid.js — second-boot-corruption 取证：捕获首次启动 write_at_by_node_id 的块写轨迹。
//
// 对比 PID 0（boot.log，安全）vs PID 1（/State/.bootready，破坏）sync 写出的块内容，
// 判定破坏发生在 read 时（sync 准备出垃圾块——前 8 字节是零/错魔数）还是 write 时
// （DMA 写错——PID 1 准备的块前 8 字节看起来正常但盘上仍是坏的）。
//
// 用法：
//   1. node build.js            # 重建干净的 disk.img（首次启动基线）
//   2. node boot/test/_wanid.js # 启动到 login 提示符，pmemsave 飞行环，解码打印
//
// 输出：每个 write_at_by_node_id 调用（pid/node/len/data前8字节）+ 其 sync 写出的
// 每个块（block#/前8字节）。重点看 PID 1 .bootready 那次写的 header/root 块前 8 字节
// 是否是垃圾。原始记录另存 fixtures/_wanid.log。
const { Vm, sleep } = require('./testlib');
const fs = require('fs');
const path = require('path');
const os = require('os');

const SOURCE_DISK = path.resolve(__dirname, '..', '..', 'disk.img');
if (!fs.existsSync(SOURCE_DISK)) {
  console.error('缺少 disk.img：先运行 node build.js');
  process.exit(2);
}
const tempDisk = path.join(os.tmpdir(), `forma-wanid-${process.pid}.img`);
fs.copyFileSync(SOURCE_DISK, tempDisk);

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
  // 启动到 login 提示符——此时 init 已写 /State/.bootready（破坏调用）。
  const reached = await waitSerial(vm, 'FormaOS login:', 150000);
  const ser = vm.serial();
  const m = ser.match(/\[FLIGHT\] ring phys=0x([0-9a-fA-F]+)/);
  if (!m) {
    console.log(`!! 未在串口找到 [FLIGHT] ring phys（reached login=${reached}）`);
    console.log('--- serial tail ---');
    console.log(ser.slice(-3000));
    vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
    await sleep(3000); try { vm.proc.kill(); } catch {}
    fs.rmSync(tempDisk, { force: true });
    process.exit(1);
  }
  const ringBase = parseInt(m[1], 16);
  const dump = await vm.pmem(ringBase, 16384 * 24);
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
  console.log(`=== ${recs.length} flight events (ring phys=0x${ringBase.toString(16)}, reached login=${reached}) ===`);
  // NVMe io 写的 DMA buffer hash（串口 [NVMEw]），与飞行环 write-hash(80) 对比。
  const nvw = ser.match(/\[NVMEw\] (lba|hash)=0x([0-9a-fA-F]+)/g) || [];
  for (let i = 0; i + 1 < nvw.length; i += 2) {
    const lba = parseInt(nvw[i].split('=0x')[1], 16);
    const h = nvw[i + 1].split('=0x')[1];
    const block = (lba - 1024) / 8;
    console.log(`[NVMEw] block=${block} (lba=${lba}) hash=0x${h}`);
  }
  for (const e of recs) {
    if (e.code === 50) {
      const pid = Number(e.arg >> 32n);
      const node = Number(e.arg & 0xFFFFFFFFn);
      const tag = node === 0xFFFFFFFE ? 'write_at_tracked (VFS, path-based)' : `write_at_by_node_id node=${node}`;
      console.log(`\n[${tag}] pid=${pid}`);
    } else if (e.code === 51) {
      console.log(`  len=${e.arg}`);
    } else if (e.code === 52) {
      console.log(`  data first8=0x${e.arg.toString(16)}`);
    } else if (e.code === 53) {
      // path 前 8 字节小端：反转成可读 ASCII 帮助辨认文件
      let s = '';
      let v = e.arg;
      for (let i = 0; i < 8; i++) { const c = Number(v & 0xFFn); s += (c >= 0x20 && c < 0x7F) ? String.fromCharCode(c) : '.'; v >>= 8n; }
      console.log(`  path first8=0x${e.arg.toString(16)} ("${s}")`);
    } else if (e.code === 60) {
      const pid = Number(e.arg >> 32n);
      const blk = Number(e.arg & 0xFFFFFFFFn);
      console.log(`  block pid=${pid} #${blk}`);
    } else if (e.code === 61) {
      console.log(`    first8=0x${e.arg.toString(16)}`);
    } else if (e.code === 80) {
      console.log(`    hash=0x${e.arg.toString(16)}`);
    } else if (e.code === 72) {
      console.log(`      generation=${e.arg}`);
    } else if (e.code === 73) {
      console.log(`      tree(root)=${e.arg}`);
    } else if (e.code === 70) {
      const pid = Number(e.arg >> 32n);
      const blk = Number(e.arg & 0xFFFFFFFFn);
      console.log(`  MOUNT READ pid=${pid} #${blk}`);
    } else if (e.code === 71) {
      // 解码 header 块：first8="RedoxFS\0" 的就是 header 副本
      let s = '';
      let v = e.arg;
      for (let i = 0; i < 8; i++) { const c = Number(v & 0xFFn); s += (c >= 0x20 && c < 0x7F) ? String.fromCharCode(c) : '.'; v >>= 8n; }
      console.log(`    first8=0x${e.arg.toString(16)} ("${s}")`);
    }
  }
  fs.writeFileSync(
    path.join(__dirname, 'fixtures', '_wanid.log'),
    recs.map(r => `${r.seq}\t${r.code}\t0x${r.arg.toString(16)}`).join('\n')
  );
  console.log('\n(raw records → boot/test/fixtures/_wanid.log)');
  vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
  await sleep(3000);
  try { vm.proc.kill(); } catch {}
  fs.rmSync(tempDisk, { force: true });
})();
