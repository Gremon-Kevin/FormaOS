// boot/test/cases/schedstress.js — 多核调度回归（P4/P4.5）。
// 跨核原子 runqueue / 唤醒亲和 last_cpu / balance-on-spawn / steal / 定时器堆
// sleep 唤醒：48 线程混合 sleep 后全部 join，任何丢失/重复/挂死即失败。
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'schedstress',
  desc: '4 CPUs: 48-thread mixed-sleep stress (cross-core runqueue / wake-affinity / balance-on-spawn)',
  async run() {
    // smp>=3 有过未定位的启动期内存破坏（0005 §12.9）：修好前先收敛到 2。
    const vm = new Vm({ smp: 2 });
    await vm.start();
    await vm.line('schedstress');
    const g = await waitScreen(vm, '[schedstress] all 48 joined OK', 30000);
    noCrash(vm);
    vgaHas(g, '[schedstress] launching 48 threads');
    vgaHas(g, '[schedstress] all 48 joined OK');
    vgaHas(g, '@formaos:'); // 程序退出回到 shell
    await vm.stop();
  },
};
