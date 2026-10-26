// boot/test/cases/rtstress.js — S1 实时调度类回归（SCHED_FIFO + POSIX sched_*）。
// 单核下验证：1) 调度类/优先级 syscall 生效；2) RT(FIFO 255) 抢占普通线程；
// 3) FIFO 同优先级不轮转（A 长先完成，B 短后完成）。
const { Vm, vgaHas, noCrash, waitScreen } = require('../testlib');

module.exports = {
  name: 'rtstress',
  desc: 'S1 RT class: sched_setscheduler/getparam/getscheduler + FIFO preempt + no-timeslice',
  async run() {
    const vm = new Vm({ smp: 1 });
    await vm.start();
    await vm.line('rtstress');
    const g = await waitScreen(vm, '[rtstress] PASS', 40000);
    noCrash(vm);
    vgaHas(g, '[rtstress] sched class set OK');
    vgaHas(g, '[rtstress] RT preempts OTHER OK');
    vgaHas(g, '[rtstress] FIFO no-timeslice OK');
    vgaHas(g, '[rtstress] PASS');
    vgaHas(g, '@formaos:');
    await vm.stop();
  },
};
