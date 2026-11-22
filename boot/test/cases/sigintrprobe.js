// boot/test/cases/sigintrprobe.js — 信号打断阻塞读（EINTR + handler）
const { Vm, serialHas, noCrash, sleep } = require('../testlib');

module.exports = {
  name: 'sigintrprobe',
  desc: '信号打断阻塞 read(0)：返回 EINTR 且 handler 已执行',
  async run() {
    const vm = new Vm();
    await vm.start();
    await vm.line('sigintrprobe');
    for (let i = 0; i < 60 && !vm.serial().includes('sigintrprobe: done'); i++) {
      if (vm.serial().includes('sigintrprobe: FAIL')) break;
      await sleep(500);
    }
    const s = vm.serial();
    noCrash(vm);
    serialHas(s, 'sigintrprobe: read n=-1 errno=4 interrupted=true');
    serialHas(s, 'sigintrprobe: handler=true');
    serialHas(s, 'sigintrprobe: done');
    await vm.stop();
  },
};
