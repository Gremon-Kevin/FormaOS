// boot/test/cases/termfeat.js — 终端新特性端到端渲染验收
// 流程:登录 root → 跑 termfeat(完整 SGR/OSC/Alt Screen/滚动区/光标/扩展 CSI/字符图)
// 断言:串口出现 "termfeat: all green"、无 [FAIL];帧缓冲有实质渲染变化。
const { Vm, noCrash, sleep } = require('../testlib');
const fs = require('fs');
const path = require('path');

const CRASH_RE = /KERNEL EXCEPTION|KERNEL PANIC|check_exception|ring-3 unresolvable fault/;

async function shot(vm, name) {
  const file = path.join(__dirname, '..', name).replace(/\\/g, '/');
  try { fs.unlinkSync(file); } catch {}
  const p = await vm.screendump(name);
  await sleep(300);
  if (!p) throw new Error('screendump 失败: ' + name);
  return p;
}
function ppmDiffBytes(a, b) {
  const A = fs.readFileSync(a), B = fs.readFileSync(b);
  if (A.length !== B.length) return Infinity;
  let d = 0;
  for (let i = 0; i < A.length; i++) if (A[i] !== B[i]) d++;
  return d;
}

// 统计 PPM 里"有文字的行带"数量:字号切换/清屏类回归会把整屏刷空,
// 只剩最后一行 + 提示符(约 2 条带)。正常保留内容时应有十余条。
function countTextBands(file) {
  const b = fs.readFileSync(file);
  let i = 0;
  const tok = () => {
    while (i < b.length && /\s/.test(String.fromCharCode(b[i]))) i++;
    let s = '';
    while (i < b.length && !/\s/.test(String.fromCharCode(b[i]))) s += String.fromCharCode(b[i++]);
    return s;
  };
  if (tok() !== 'P6') throw new Error('不是 P6 PPM: ' + file);
  const w = parseInt(tok(), 10);
  const h = parseInt(tok(), 10);
  parseInt(tok(), 10);
  i++; // maxval 后的单个空白
  let bands = 0;
  let inBand = false;
  for (let y = 0; y < h; y++) {
    let ink = 0;
    for (let x = 0; x < w; x++) {
      const p = i + (y * w + x) * 3;
      if (b[p] + b[p + 1] + b[p + 2] > 120) ink++;
    }
    if (ink > 3) {
      if (!inBand) { bands++; inBand = true; }
    } else {
      inBand = false;
    }
  }
  return bands;
}

module.exports = {
  name: 'termfeat',
  desc: '终端新特性:完整 SGR/颜色、OSC、Alt Screen、滚动区、扩展 CSI、字符图',
  async run() {
    const vm = new Vm();
    await vm.start();
    const baseShot = await shot(vm, '_dbg_termfeat0.ppm');
    const mark = vm.serial().length;

    await vm.line('termfeat', { wait: false });
    let done = false;
    for (let i = 0; i < 120 && !done; i++) {
      const s = vm.serial();
      if (s.match(CRASH_RE)) throw new Error('termfeat 阶段检测到崩溃签名');
      const tail = s.slice(mark);
      if (tail.includes('termfeat: all green') || tail.includes('termfeat: FAIL')) done = true;
      await sleep(1000);
    }
    if (!done) throw new Error('termfeat 终态未出现(无输出/楔死)');

    const after = await shot(vm, '_dbg_termfeat1.ppm');
    const painted = ppmDiffBytes(baseShot, after);
    if (painted < 10000) throw new Error('帧缓冲无实质渲染(diff=' + painted + 'B)');
    // 字号阶段(OSC 50)不得把此前输出全部抹掉:终屏应保留多条文本行。
    const bands = countTextBands(after);
    if (bands < 5) {
      throw new Error('字号切换后屏幕内容丢失:只剩 ' + bands + ' 条文本行');
    }

    // 回滚:Shift+PgUp 应把视图切到历史(像素变化),Shift+PgDn 回到实时。
    await vm.line('echo scroll-base');
    const live = await shot(vm, '_dbg_termfeat_live.ppm');
    vm.serialSock.write('\x1b[5;2~');
    await sleep(600);
    const up = await shot(vm, '_dbg_termfeat_scroll.ppm');
    const scrolled = ppmDiffBytes(live, up);
    if (scrolled < 10000) {
      throw new Error('Shift+PgUp 后屏幕无变化(diff=' + scrolled + 'B):回滚未生效');
    }
    vm.serialSock.write('\x1b[6;2~');
    await sleep(600);
    const back = await shot(vm, '_dbg_termfeat_scrollback.ppm');
    const restored = ppmDiffBytes(live, back);
    if (restored >= scrolled) {
      throw new Error('Shift+PgDn 未回到实时视图(diff=' + restored + ' >= ' + scrolled + ')');
    }
    // 单行滚动也走同一条链路。
    vm.serialSock.write('\x1b[1;2A');
    await sleep(400);
    const oneLine = await shot(vm, '_dbg_termfeat_line.ppm');
    if (ppmDiffBytes(back, oneLine) < 2000) {
      throw new Error('Shift+Up 单行回滚无变化');
    }
    vm.serialSock.write('\x1b[1;2B');
    await sleep(400);

    const driven = vm.serial().slice(mark);
    if (driven.includes('termfeat: FAIL') || driven.includes('[FAIL]')) {
      throw new Error('termfeat 存在 FAIL\n' +
        driven.split('\n').filter(l => l.includes('FAIL')).join('\n'));
    }
    noCrash(vm);
    console.log('TERMFEAT: PASS');
    await vm.stop();
  },
};
