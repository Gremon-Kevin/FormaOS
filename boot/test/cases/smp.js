// SMP multi-core boot regression.
// APs announce themselves on serial and keep servicing their local timer;
// the BSP must reach the shell.
const { Vm, serialHas, vgaHas, noCrash, sleep, waitPrompt } = require('../testlib');

module.exports = {
  name: 'smp',
  desc: '4 CPUs: AP startup and BSP shell readiness',
  async run() {
    // 这条用例专门验证 4 核（断言 CPU1/2/3 上线并跑本地定时器）。smp>=3
    // 的启动期残余内存破坏（0005 §12.9）未修好前，它会是已知失败的用例——
    // 刻意保留，避免把缺陷藏起来。
    const vm = new Vm({ smp: 4 });
    await vm.start();
    await waitPrompt(vm, 10000);

    const s = vm.serial();
    noCrash(vm);
    serialHas(s, '[SMP] CPU 1 ', 'AP #1 did not start');
    serialHas(s, '[SMP] CPU 2 ', 'AP #2 did not start');
    serialHas(s, '[SMP] CPU 3 ', 'AP #3 did not start');
    serialHas(s, '[SMP] CPU 1 timer active', 'AP #1 did not execute its local timer');
    serialHas(s, '[SMP] CPU 2 timer active', 'AP #2 did not execute its local timer');
    serialHas(s, '[SMP] CPU 3 timer active', 'AP #3 did not execute its local timer');

    const g0 = await vm.vga();
    vgaHas(g0, '@formaos:');
    await vm.line('echo smp-ok');
    const g1 = await vm.vga();
    vgaHas(g1, 'smp-ok');

    await vm.stop();
  },
};
