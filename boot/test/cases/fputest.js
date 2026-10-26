// boot/test/cases/fputest.js — XSAVE/AVX 状态保存回归(Phase M1)
// 依赖 testlib 的 `-cpu max`(qemu64 无 AVX,内核会走 FXSAVE 回退,SKIP)。
const { Vm, vgaHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'fputest',
  desc: 'XSAVE/AVX:多线程寄存器完整性 + fork FPU 继承(无 AVX-512 时 T4 SKIP)',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('fputest');
    // 4 线程 × 64 次 sched_yield 往返 + fork,给足执行时间。
    await sleep(10000);
    const g = await vm.vga();
    noCrash(vm);
    if (g.text.includes('[SKIP] all tests')) {
      throw new Error('CPU lacks AVX:-cpu max 未生效或 QEMU 过旧');
    }
    vgaHas(g, '[PASS] osxsave-cpuid');
    vgaHas(g, '[PASS] xcr0-avx-enabled');
    vgaHas(g, '[PASS] avx2-multithread-roundtrip');
    vgaHas(g, '[PASS] fork-fpu-inherit');
    // 程序退出后应回到 shell 提示符
    vgaHas(g, '@formaos:');
    await vm.stop();
  },
};
