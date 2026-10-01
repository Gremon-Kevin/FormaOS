// 丢键定位:复现 sleep& 后丢键,转储飞行环 code30 原始 scancode,
// 判定丢失在内核 IRQ 层以下(注入/控制器)还是以上(keybdmgr/tty)。
const { Vm, sleep } = require('../testlib');
const fs = require('fs');

const RING_SLOTS = 4096;
const RING_SIZE = RING_SLOTS * 24;

// 注入侧期望:qcode 序列由 testlib keysFor 生成;这里记录注入的字符串,
// 与环内 code30 解码串比对。
function decodeAll(raw) {
  let shift = false, e0 = false, out = '';
  for (const sc of raw) {
    if (sc === 0xe0) { e0 = true; continue; }
    if (e0) { e0 = false; continue; }
    if (sc === 0xaa || sc === 0xb6) { shift = false; continue; }
    if (sc & 0x80) continue;
    if (sc === 0x2a || sc === 0x36) { shift = true; continue; }
    const MAP = [0,0x1b,0x31,0x32,0x33,0x34,0x35,0x36,0x37,0x38,0x39,0x30,0x2d,0x3d,0x08,0x09,0x71,0x77,0x65,0x72,0x74,0x79,0x75,0x69,0x6f,0x70,0x5b,0x5d,0x0a,0,0x61,0x73,0x64,0x66,0x67,0x68,0x6a,0x6b,0x6c,0x3b,0x27,0x60,0,0x5c,0x7a,0x78,0x63,0x76,0x62,0x6e,0x6d,0x2c,0x2e,0x2f,0,0x2a,0,0x20];
    if (sc >= MAP.length) continue;
    const ch = shift ? 0 : MAP[sc]; // 简化:探针无 shift
    shift = false;
    if (ch) out += String.fromCharCode(ch);
  }
  return out;
}

(async () => {
  const vm = new Vm();
  await vm.start();
  // 复现序列:与 shfeat 相同(两行后台作业,紧跟 jobs / echo)
  await vm.line('sleep 1 &');
  await vm.line('sleep 1 &');
  await vm.line('jobs');
  await vm.line('echo done-marker');
  await sleep(1500);

  // 抓环
  const mm = vm.serial().match(/\[FLIGHT\] ring phys=0x([0-9a-fA-F]+)/);
  if (!mm) { console.log('no ring phys'); process.exit(1); }
  const ringBase = parseInt(mm[1], 16);
  const dump = await vm.pmem(ringBase, RING_SIZE);
  const raw = [];
  const all = [];
  for (let i = 0; i < RING_SLOTS; i++) {
    const o = i * 24;
    const seq = dump.readUInt32LE(o) >>> 0;
    if (seq === 0 || seq === 0xffffffff) continue;
    const code = dump.readUInt32LE(o + 8) >>> 0;
    const arg = dump.readUInt32LE(o + 16) >>> 0;
    all.push({ seq, code, arg });
    if (code === 30) raw.push(arg & 0xff);
  }
  all.sort((a, b) => a.seq - b.seq);
  const last30 = all.slice(-30).map(e => `seq=${e.seq} code=${e.code} arg=0x${e.arg.toString(16)}`);
  console.log('=== ring total events:', all.length, 'seq range:', all[0]?.seq, '-', all[all.length-1]?.seq);
  console.log('=== last 30 events (any code) ===');
  console.log(last30.join('\n'));
  const decoded = decodeAll(raw);
  console.log('=== ring code30 scancodes:', raw.length);
  console.log('=== decoded stream ===');
  console.log(JSON.stringify(decoded));
  const g = await vm.vga();
  console.log('=== screen tail ===');
  console.log(g.text.trim().split('\n').slice(-8).join('\n'));
  fs.writeFileSync('D:/formasrc/boot/_bgloss_raw.json', JSON.stringify(raw));
  await vm.stop();
})().catch(e => { console.error('ERR', e.message); process.exit(1); });
