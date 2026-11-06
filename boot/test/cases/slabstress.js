// boot/test/cases/slabstress.js — 启动期 per-CPU 堆压力自检
//
// 内核在每颗 AP 上线时和 BSP 启动完成后各跑一遍 `heap::slab_stress`：
// 随机大小/对齐分配、图案校验、随机回收。不匹配会 panic（整机启动失败），
// 所以这里只需断言串口里四颗核各有一行 mismatches=0。
//
// 这条用例的价值：per-CPU 杂志（`SLAB_ENABLED`）一旦串块，图案校验会
// 立刻抓到；它同时是"打开/关闭杂志"的对照实验。
const { Vm, noCrash } = require('../testlib');

module.exports = {
  name: 'slabstress',
  desc: '启动期 4 核并发堆压力：随机分配/图案校验，mismatches 必须为 0',
  async run() {
    // 本用例断言"4 个核各有一行 stress round"。testlib 的默认 SMP 已为
    // 主线/CI 收到 2，这里必须显式要 4，否则永远凑不齐 4 条记录。
    const vm = new Vm({ smp: 4 });
    await vm.start();
    try {
      await vm.line('echo slab-ok');
      const s = vm.serial();
      noCrash(vm);
      // 每颗核一行：cpu|rounds=0x<CPU>00000bb8
      const rounds = s.match(/\[HEAP\] stress cpu\|rounds=/g) || [];
      if (rounds.length < 4) {
        throw new Error(
          `期望 4 颗核都有堆压力记录，实际 ${rounds.length}\n` +
            s.split('\n').filter(l => l.includes('[HEAP]') || l.includes('[SMP]')).slice(-20).join('\n'),
        );
      }
      const bad = s.match(/\[HEAP\] stress mismatches=0x[0-9a-f]+/g) || [];
      const nonZero = bad.filter(l => !l.endsWith('0x0000000000000000'));
      if (bad.length < 4 || nonZero.length > 0) {
        throw new Error(
          `堆压力校验失败：${bad.length} 条记录，异常 ${nonZero.length} 条\n` + nonZero.join('\n'),
        );
      }
      // 0005 §11.3.2：每尺寸类都要有命中/未命中计数，且命中不能全为 0
      // （3000 轮 × 4 核的小对象分配，正常应几乎全部命中本核杂志）。
      const hitsLines = s.match(/\[HEAP\] slab hits size\|hits=/g) || [];
      const missLines = s.match(/\[HEAP\] slab miss size\|miss=/g) || [];
      if (hitsLines.length < 6 || missLines.length < 6) {
        throw new Error(`slab 命中率统计缺失：hits=${hitsLines.length} miss=${missLines.length}`);
      }
      let totalHits = 0;
      for (const m of s.matchAll(/\[HEAP\] slab hits size\|hits=0x([0-9a-f]+)/g)) {
        totalHits += Number(BigInt('0x' + m[1]) & 0xffffffffn);
      }
      if (totalHits === 0) {
        throw new Error('slab 命中计数为 0（per-CPU 杂志没有命中？）');
      }
      let totalMiss = 0;
      for (const m of s.matchAll(/\[HEAP\] slab miss size\|miss=0x([0-9a-f]+)/g)) {
        totalMiss += Number(BigInt('0x' + m[1]) & 0xffffffffn);
      }
      const rate = ((100 * totalHits) / (totalHits + totalMiss)).toFixed(1);
      console.log(`      slab hits=${totalHits} miss=${totalMiss} rate=${rate}%`);
    } finally {
      await vm.stop();
    }
  },
};
