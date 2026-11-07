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
