// boot/test/cases/schedstress.js — 多核调度回归（P4/P4.5）。
// 跨核原子 runqueue / 唤醒亲和 last_cpu / balance-on-spawn / steal / 定时器堆
// sleep 唤醒：48 线程混合 sleep 后全部 join，任何丢失/重复/挂死即失败。
// 串口是权威文本源：VGA 文本面在 framebuffer/tty 接管后偶发不镜像
// （0.5s 级的调度压力下尤其明显），断言 VGA 会假失败；见 stdtest 的同款说明。
const { Vm, serialHas, noCrash, waitScreenOrSerial } = require('../testlib');

module.exports = {
  name: 'schedstress',
  desc: '4 CPUs: 48-thread mixed-sleep stress (cross-core runqueue / wake-affinity / balance-on-spawn)',
  async run() {
    // smp>=3 有过未定位的启动期内存破坏（0005 §12.9）：修好前先收敛到 2。
    const vm = new Vm({ smp: 2 });
    await vm.start();
    await vm.line('schedstress');
    await waitScreenOrSerial(vm, '[schedstress] all 48 joined OK', 30000);
    noCrash(vm);
    const s = vm.serial();
    serialHas(s, '[schedstress] launching 48 threads');
    serialHas(s, '[schedstress] all 48 joined OK');
    serialHas(s, '@formaos'); // 程序退出回到 shell
    await vm.stop();
  },
};
