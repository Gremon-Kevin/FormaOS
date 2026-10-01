// boot/tests/kbdprobe.js — 输入链路丢键取证。
//
// 原理:内核 IRQ1 现以 flight::trace(30, sc) 记录每条原始 scancode。
// 本探针注入一组已知按键,然后抓飞行环,在宿主侧:
//   1. 用与 keybdmgr 相同的解码逻辑还原字符流;
//   2. 与注入的期望文本逐字符对比 → 定位丢失/插入发生在
//      内核/QEMU 层(原始流已错)还是 keybdmgr→kbdout→tty 链(原始流正确)。
// 末尾 cat 取证文件回屏,交叉验证下游。
const { Vm, sleep } = require('../testlib');
const fs = require('fs');

// FLIGHT_RING 物理地址(nm kernel.elf 查得;identity 映射 <1GiB)
const RING_ADDR = 0x36ff50;
const RING_SLOTS = 4096;
const RING_SIZE = RING_SLOTS * 24;

// ---- 宿主侧 qcode → Set-1 scancode(与 testlib KEYMAP 对应) ----
const QCODE_SC = {
  q: 0x10, w: 0x11, e: 0x12, r: 0x13, t: 0x14, y: 0x15, u: 0x16, i: 0x17,
  o: 0x18, p: 0x19, a: 0x1e, s: 0x1f, d: 0x20, f: 0x21, g: 0x22, h: 0x23,
  j: 0x24, k: 0x25, l: 0x26, z: 0x2c, x: 0x2d, c: 0x2e, v: 0x2f, b: 0x30,
  n: 0x31, m: 0x32,
  '1': 0x02, '2': 0x03, '3': 0x04, '4': 0x05, '5': 0x06,
  '6': 0x07, '7': 0x08, '8': 0x09, '9': 0x0a, '0': 0x0b,
  minus: 0x0c, equal: 0x0d, tab: 0x0f, bracket_left: 0x1a, bracket_right: 0x1b,
  ret: 0x1c, semicolon: 0x27, apostrophe: 0x28, grave_accent: 0x29,
  backslash: 0x2b, comma: 0x33, dot: 0x34, slash: 0x35, spc: 0x39,
};
// 期望字符流(每个元素 = {ch, scancodes:[...]})
function expectFor(line) {
  const ev = [];
  for (const ch of line) {
    let combo;
    if (ch >= 'a' && ch <= 'z') combo = [ch];
    else if (ch >= 'A' && ch <= 'Z') combo = ['shift+' + ch.toLowerCase()];
    else if (ch >= '0' && ch <= '9') combo = [ch];
    else {
      const KM = { ' ': 'spc', '/': 'slash', '.': 'dot', '-': 'minus', '|': 'shift+backslash', '>': 'shift+dot', '<': 'shift+comma', ',': 'comma', ':': 'shift+semicolon', ';': 'semicolon', '=': 'equal', '_': 'shift+minus', '\\': 'backslash', '*': 'shift+8', '+': 'shift+equal', '!': 'shift+1', '?': 'shift+slash', '"': 'shift+apostrophe', "'": 'apostrophe', '&': 'shift+7', '~': 'shift+grave_accent', '@': 'shift+2', '#': 'shift+3', '$': 'shift+4', '%': 'shift+5', '^': 'shift+6', '(': 'shift+9', ')': 'shift+0', '{': 'shift+bracket_left', '}': 'shift+bracket_right', '[': 'bracket_left', ']': 'bracket_right' };
      combo = KM[ch] ? [KM[ch]] : null;
    }
    if (!combo) continue;
    const codes = [];
    for (const qc of combo.join('+').split('+')) {
      if (qc === 'shift') { codes.push(0x2a); codes.push(0xaa); continue; }
      const sc = QCODE_SC[qc];
      if (sc === undefined) continue;
      codes.push(sc); codes.push(sc | 0x80);
    }
    ev.push({ ch, codes });
  }
  return ev;
}

// ---- 与 keybdmgr 相同的解码器(宿主口) ----
const MAP_NORMAL = [0,0x1b,0x31,0x32,0x33,0x34,0x35,0x36,0x37,0x38,0x39,0x30,0x2d,0x3d,0x08,0x09,0x71,0x77,0x65,0x72,0x74,0x79,0x75,0x69,0x6f,0x70,0x5b,0x5d,0x0a,0,0x61,0x73,0x64,0x66,0x67,0x68,0x6a,0x6b,0x6c,0x3b,0x27,0x60,0,0x5c,0x7a,0x78,0x63,0x76,0x62,0x6e,0x6d,0x2c,0x2e,0x2f,0,0x2a,0,0x20];
const MAP_SHIFT  = [0,0x1b,0x21,0x40,0x23,0x24,0x25,0x5e,0x26,0x2a,0x28,0x29,0x5f,0x2b,0x08,0x09,0x51,0x57,0x45,0x52,0x54,0x59,0x55,0x49,0x4f,0x50,0x7b,0x7d,0x0a,0,0x41,0x53,0x44,0x46,0x47,0x48,0x4a,0x4b,0x4c,0x3a,0x22,0x7e,0,0x7c,0x5a,0x58,0x43,0x56,0x42,0x4e,0x4d,0x3c,0x3e,0x3f,0,0x2a,0,0x20];
function decodeAll(raw) {
  let shift = false, e0 = false, out = '';
  const events = [];
  for (const sc of raw) {
    if (sc === 0xe0) { e0 = true; continue; }
    if (e0) { e0 = false; continue; } // 箭头等扩展键:探针文本不含
    if (sc === 0xaa || sc === 0xb6) { shift = false; continue; }
    if (sc & 0x80) continue;
    if (sc === 0x2a || sc === 0x36) { shift = true; continue; }
    if (sc >= MAP_NORMAL.length) continue;
    const ch = shift ? MAP_SHIFT[sc] : MAP_NORMAL[sc];
    shift = false; // 保守:make 后视为 shift 已释放(注入器总是 make/break 成对)
    if (ch) out += String.fromCharCode(ch);
  }
  return out;
}

module.exports = {
  name: 'kbdprobe',
  desc: '输入链路丢键取证(飞行环原始 scancode)',
  async run() {
    const vm = new Vm();
    await vm.start();
    const lines = [];
    for (let i = 1; i <= 8; i++) {
      // 混合大小写/数字/点/斜杠/重定向:覆盖 shift make+break 配对
      lines.push(`echo Ab${i}.xY/z > /State/kp${i}.txt`);
    }
    const expected = [];
    fs.writeFileSync('D:/formasrc/boot/_kbdprobe.log', '');
    for (const line of lines) {
      for (const { ch, codes } of expectFor(line)) expected.push({ ch, codes });
      try { await vm.line(line); } catch (e) { fs.appendFileSync('D:/formasrc/boot/_kbdprobe.log', 'line err: ' + e.message.slice(0, 200) + '\n'); }
    }
    // 立即抓环:此刻环尾部恰为 8 条探针行的 scancode(后续取证 cat
    // 的击键不能再混进来,否则尾部对位失准)。
    const ringCapture = (async () => {
      const mm = vm.serial().match(/\[FLIGHT\] ring phys=0x([0-9a-fA-F]+)/);
      if (!mm) { fs.appendFileSync('D:/formasrc/boot/_kbdprobe.log', 'no [FLIGHT] ring phys in serial\n'); return []; }
      const ringBase = parseInt(mm[1], 16);
      const dump = await vm.pmem(ringBase, RING_SIZE);
      const out = [];
      for (let i = 0; i < RING_SLOTS; i++) {
        const o = i * 24;
        const seq = dump.readUInt32LE(o) >>> 0;
        if (seq === 0 || seq === 0xffffffff) continue;
        const code = dump.readUInt32LE(o + 8) >>> 0;
        const arg = dump.readUInt32LE(o + 16) >>> 0;
        out.push({ seq, code, arg });
      }
      out.sort((a, b) => a.seq - b.seq);
      fs.appendFileSync('D:/formasrc/boot/_kbdprobe.log', `ring at 0x${ringBase.toString(16)}: ${out.length} events\n`);
      return out;
    })();
    // 回读取证文件
    for (let i = 1; i <= 8; i++) {
      try { await vm.line(`cat /State/kp${i}.txt`); } catch {}
      const g = await vm.vga();
      fs.appendFileSync('D:/formasrc/boot/_kbdprobe.log', '--- kp' + i + ' ---\n' + g.text.split('\n').filter(l => l.trim()).slice(-8).join('\n') + '\n');
    }
    const recs = await ringCapture;
    // 抓飞行环 → 宿主解析。内核是 PIE(nm 给的是镜像内偏移,物理地址
    // = 装载基址+偏移,基址运行时才定)→ 与 boottime.js 相同:dump 大窗
    // 口后按"连续槽 seq 等差(1=未满环 / SLOTS=已满环)"扫描定位 ring。
    // 要求 100 槽连续等差,普通内存几乎不可能误报。
    // (环已在探针行打完后立即抓取,见上方 ringCapture)
    const scCodes = recs.filter(r => r.code === 30);
    const raw = scCodes.map(r => r.arg & 0xff);
    fs.writeFileSync('D:/formasrc/boot/_kbdprobe_raw.json', JSON.stringify({ count: raw.length, raw }));
    const decoded = decodeAll(raw);
    // 期望字符流(注入顺序,不含回车)
    const want = expected.map(e => e.ch).join('');
    const expCodes = expected.flatMap(e => e.codes);
    // 环里还混着登录/取证 cat 的击键 → 取尾部与期望长度对齐后逐位对比
    const tail = raw.length >= expCodes.length ? raw.slice(raw.length - expCodes.length) : raw;
    let firstDiff = -1;
    const n = Math.min(tail.length, expCodes.length);
    for (let i = 0; i < n; i++) {
      if (tail[i] !== expCodes[i]) { firstDiff = i; break; }
    }
    const decodedTail = decodeAll(tail);
    const report = {
      injectedChars: want.length,
      expectedScancodes: expCodes.length,
      capturedScancodes: raw.length,
      firstDiff,
      rawMatchesExpected: firstDiff === -1 && tail.length === expCodes.length,
      decodedTail: decodedTail.slice(-120),
      wantTail: want.slice(-120),
      decodedMatches: decodedTail === want,
    };
    fs.writeFileSync('D:/formasrc/boot/_kbdprobe_report.json', JSON.stringify(report, null, 2));
    console.log('[kbdprobe] ' + JSON.stringify(report, null, 2));
    if (!report.rawMatchesExpected) {
      console.log('[kbdprobe] 原始 scancode 流与注入序列分歧 → 丢失在 QEMU/内核 IRQ 层');
    } else if (!report.decodedMatches) {
      console.log('[kbdprobe] 原始流正确但解码文本不符 → 解码器状态机问题(shift 配对等)');
    } else {
      console.log('[kbdprobe] 内核侧原始流+解码均正确 → 丢失在 keybdmgr→kbdout→tty 链');
    }
    vm.sock.write(JSON.stringify({ execute: 'quit' }) + '\n');
    await sleep(4000);
    try { vm.proc.kill(); } catch {}
  },
};
